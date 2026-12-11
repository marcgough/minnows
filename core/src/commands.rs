//! The few things the remote side may ask for besides files: run a command
//! from the user's list, list what is on it, or take a picture of the screen.
//!
//! There is no command line. A request is one line:
//!   list                      what may be run here
//!   run <name> [arguments]    run a command from the list
//!   screenshot                a PNG of the screen, sent back as the output
//! Anything else is refused. A command is started directly as a program with
//! its arguments, never through a shell, so nothing can be chained onto it.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use russh::server::Msg;
use russh::Channel;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

use super::approvals::Ask;
use super::config::{AllowedCommand, Screenshots};
use super::Rules;

/// A command still running after this long is stopped.
const RUN_LIMIT: Duration = Duration::from_secs(15 * 60);
/// The exit code for "refused", as a shell uses for "may not be run".
const REFUSED: u32 = 126;

/// Split a line into words. Double or single quotes keep spaces together.
pub fn split(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            None => {
                word.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err("A quote is not closed.".to_string());
    }
    if started {
        words.push(word);
    }
    Ok(words)
}

/// Find the program a name refers to, as Windows would: as given if it is a
/// path, otherwise along PATH trying each kind of program file.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let extensions: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .filter(|e| !e.is_empty())
            .map(|e| e.to_string())
            .collect()
    } else {
        Vec::new()
    };
    let candidates = |base: &Path| -> Option<PathBuf> {
        if base.extension().is_some() && base.is_file() {
            return Some(base.to_path_buf());
        }
        for ext in &extensions {
            let mut with = base.as_os_str().to_os_string();
            with.push(ext);
            let with = PathBuf::from(with);
            if with.is_file() {
                return Some(with);
            }
        }
        (!cfg!(windows) && base.is_file()).then(|| base.to_path_buf())
    };
    let given = Path::new(name);
    if given.components().count() > 1 {
        return candidates(given)
            .and_then(|p| std::fs::canonicalize(p).ok())
            .map(plain);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| candidates(&dir.join(name)))
}

/// Windows' long form `\\?\C:\...` back to the form people know.
fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

/// Whether a program sits inside any shared folder, where Muse might change it.
fn program_inside_a_share(rules: &Rules, program: &Path) -> bool {
    let Ok(program) = std::fs::canonicalize(program) else {
        return true;
    };
    rules
        .folders
        .iter()
        .filter_map(|f| std::fs::canonicalize(&f.path).ok())
        .any(|share| program.starts_with(share))
}

/// How often a command really asks: always every time where Muse can add
/// arguments, or can change the files in its folder.
pub fn effective_tier(command: &AllowedCommand, folder_writable: bool) -> u8 {
    if command.extra_args || folder_writable {
        2
    } else {
        command.tier.min(2)
    }
}

/// At most this many commands run at once, however many are asked for.
const MAX_RUNNING: usize = 4;
static RUNNING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// One running command, counted until it is dropped.
struct Running;

impl Running {
    fn start() -> Option<Self> {
        use std::sync::atomic::Ordering;
        RUNNING
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < MAX_RUNNING).then_some(n + 1)
            })
            .ok()
            .map(|_| Running)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The command as one line, with quotes where a word has spaces.
pub fn shown(program: &Path, args: &[String]) -> String {
    let quoted = |word: &str| {
        if word.is_empty() || word.contains(|c: char| c.is_whitespace() || c == '"') {
            format!("\"{}\"", word.replace('"', "\\\""))
        } else {
            word.to_string()
        }
    };
    std::iter::once(quoted(&program.to_string_lossy()))
        .chain(args.iter().map(|a| quoted(a)))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn tier_words(tier: u8) -> &'static str {
    match tier {
        0 => "runs without asking",
        1 => "asks once per session",
        _ => "asks every time",
    }
}

fn listing(rules: &Rules) -> String {
    let mut text = String::from(
        "MINNOWS Computer Access. Requests: list | run <name> [arguments] | screenshot\n\n",
    );
    if rules.commands.is_empty() {
        text.push_str("No commands are on the list.\n");
    } else {
        text.push_str("Commands on the list:\n");
        for c in &rules.commands {
            text.push_str(&format!(
                "  {}  ->  {}   (in /{}; {}{})\n",
                c.name,
                shown(
                    Path::new(c.program.file_name().unwrap_or_default()),
                    &c.args
                ),
                c.folder,
                tier_words(effective_tier(
                    c,
                    rules
                        .folders
                        .iter()
                        .any(|f| f.writable && f.name.eq_ignore_ascii_case(&c.folder))
                )),
                if c.extra_args {
                    "; you may add arguments"
                } else {
                    "; no extra arguments"
                },
            ));
        }
    }
    text.push_str(match rules.screenshots {
        Screenshots::Off => "\nScreenshots: off.\n",
        Screenshots::Ask => "\nScreenshots: on, approved on the PC each time. The PNG is the output of `screenshot`.\n",
        Screenshots::Free => "\nScreenshots: on. The PNG is the output of `screenshot`.\n",
    });
    text.push_str("Approvals are given on the PC itself and time out after two minutes. A refusal is final: do not retry.\n");
    text
}

async fn finish(channel: &Channel<Msg>, code: u32) {
    let _ = channel.exit_status(code).await;
    let _ = channel.eof().await;
    let _ = channel.close().await;
}

async fn refuse(rules: &Rules, channel: &Channel<Msg>, who: &str, line: &str, why: &str) {
    (rules.log)(format!("Refused a request from {who}: `{line}` ({why})"));
    let _ = channel
        .extended_data(1, format!("MINNOWS refused this: {why}\n").as_bytes())
        .await;
    finish(channel, REFUSED).await;
}

/// Answer one request. The channel is closed when this returns.
pub async fn handle(rules: Arc<Rules>, who: String, line: String, mut channel: Channel<Msg>) {
    let words = match split(&line) {
        Ok(words) if !words.is_empty() => words,
        _ => {
            return refuse(
                &rules,
                &channel,
                &who,
                &line,
                "not a request MINNOWS understands",
            )
            .await
        }
    };
    match (words[0].as_str(), words.len()) {
        ("list" | "help", 1) => {
            (rules.log)(format!("{who} asked what may be run"));
            let _ = channel.data(listing(&rules).as_bytes()).await;
            finish(&channel, 0).await;
        }
        ("screenshot", 1) => screenshot(&rules, &who, &line, &channel).await,
        ("run", n) if n >= 2 => {
            run(&rules, &who, &line, &words[1], &words[2..], &mut channel).await
        }
        _ => {
            refuse(
                &rules,
                &channel,
                &who,
                &line,
                "only `list`, `run <name>` and `screenshot` exist; there is no command line",
            )
            .await
        }
    }
}

async fn screenshot(rules: &Rules, who: &str, line: &str, channel: &Channel<Msg>) {
    let tier = match rules.screenshots {
        Screenshots::Off => {
            return refuse(rules, channel, who, line, "screenshots are turned off").await
        }
        // Every picture is asked for: one yes never covers the next.
        Screenshots::Ask => 2,
        Screenshots::Free => 0,
    };
    let outcome = rules
        .approvals
        .check(
            "screenshot",
            Ask {
                who: who.to_string(),
                what: "Take a picture of the screen".to_string(),
                project: String::new(),
                exact: "A screenshot of everything showing on all screens, sent to Muse"
                    .to_string(),
                folder: String::new(),
                note: "Close or minimise anything private first. MINNOWS keeps no copy."
                    .to_string(),
                tier,
            },
        )
        .await;
    if !outcome.allowed() {
        return refuse(rules, channel, who, line, outcome.words()).await;
    }
    match tokio::task::spawn_blocking(capture_screen).await {
        Ok(Ok(png)) => {
            (rules.log)(format!(
                "Screenshot sent to {who} ({} KB; {})",
                png.len() / 1024,
                outcome.words()
            ));
            let _ = channel.data(&png[..]).await;
            finish(channel, 0).await;
        }
        Ok(Err(err)) => {
            refuse(
                rules,
                channel,
                who,
                line,
                &format!("the screen could not be captured: {err}"),
            )
            .await
        }
        Err(_) => {
            refuse(
                rules,
                channel,
                who,
                line,
                "the screen could not be captured",
            )
            .await
        }
    }
}

async fn run(
    rules: &Rules,
    who: &str,
    line: &str,
    name: &str,
    extra: &[String],
    channel: &mut Channel<Msg>,
) {
    let Some(command) = rules
        .commands
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(name))
    else {
        return refuse(rules, channel, who, line, "that command is not on the list").await;
    };
    if !extra.is_empty() && !command.extra_args {
        return refuse(
            rules,
            channel,
            who,
            line,
            "that command takes no extra arguments",
        )
        .await;
    }
    if extra.iter().any(|a| a.contains(['\0', '\n', '\r'])) {
        return refuse(
            rules,
            channel,
            who,
            line,
            "an argument has a line break in it",
        )
        .await;
    }
    let Some(folder) = rules
        .folders
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case(&command.folder))
    else {
        return refuse(rules, channel, who, line, "its folder is no longer shared").await;
    };
    let Ok(folder_path) = std::fs::canonicalize(&folder.path).map(plain) else {
        return refuse(rules, channel, who, line, "its folder cannot be found").await;
    };
    if !command.program.is_file() {
        return refuse(
            rules,
            channel,
            who,
            line,
            "its program is no longer where it was",
        )
        .await;
    }
    // A program inside a shared folder could have been rewritten by Muse.
    if program_inside_a_share(rules, &command.program) {
        return refuse(
            rules,
            channel,
            who,
            line,
            "its program is inside a shared folder, where it could be changed",
        )
        .await;
    }
    let _running = match Running::start() {
        Some(running) => running,
        None => {
            return refuse(
                rules,
                channel,
                who,
                line,
                "too many commands are running already",
            )
            .await
        }
    };

    let args: Vec<String> = command.args.iter().chain(extra).cloned().collect();
    let exact = shown(&command.program, &args);
    // Where Muse can change files, a command can end up running what Muse
    // wrote (a script, a git hook, a package.json entry). So it is shown
    // every time, with a warning.
    let writable = folder.writable;
    let note = if writable {
        "Muse can change files in this folder, so this command may run something Muse wrote there."
            .to_string()
    } else {
        String::new()
    };
    let tier = effective_tier(command, writable);
    let outcome = rules
        .approvals
        .check(
            &format!("run:{}", command.name.to_lowercase()),
            Ask {
                who: who.to_string(),
                what: format!("Run the command \"{}\"", command.name),
                project: folder.name.clone(),
                exact: exact.clone(),
                folder: folder_path.display().to_string(),
                note,
                tier,
            },
        )
        .await;
    if !outcome.allowed() {
        return refuse(rules, channel, who, line, outcome.words()).await;
    }

    (rules.log)(format!(
        "{who} ran `{exact}` in {} (tier {tier}: {})",
        folder_path.display(),
        outcome.words()
    ));
    let mut process = tokio::process::Command::new(&command.program);
    process
        .args(&args)
        .current_dir(&folder_path)
        // Windows would otherwise look in the working folder first for the
        // programs a script calls, so a planted node.bat could stand in for node.
        .env("NoDefaultCurrentDirectoryInExePath", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    process.creation_flags(0x0800_0000); // no console window
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(err) => {
            (rules.log)(format!("`{}` could not be started: {err}", command.name));
            let _ = channel
                .extended_data(1, format!("MINNOWS could not start it: {err}\n").as_bytes())
                .await;
            return finish(channel, 127).await;
        }
    };

    // Pass the output on as it comes.
    let (send, mut output) = mpsc::channel::<(bool, Vec<u8>)>(16);
    fn pump(
        mut from: impl tokio::io::AsyncRead + Unpin + Send + 'static,
        is_err: bool,
        send: mpsc::Sender<(bool, Vec<u8>)>,
    ) {
        tokio::spawn(async move {
            let mut buf = vec![0u8; 16 * 1024];
            while let Ok(n) = from.read(&mut buf).await {
                if n == 0 || send.send((is_err, buf[..n].to_vec())).await.is_err() {
                    break;
                }
            }
        });
    }
    if let Some(out) = child.stdout.take() {
        pump(out, false, send.clone());
    }
    if let Some(err) = child.stderr.take() {
        pump(err, true, send.clone());
    }
    drop(send);

    let pid = child.id();
    let deadline = tokio::time::Instant::now() + RUN_LIMIT;
    let mut bytes = 0usize;
    let mut stopped: Option<&str> = None;
    loop {
        tokio::select! {
            chunk = output.recv() => match chunk {
                Some((is_err, data)) => {
                    bytes += data.len();
                    let sent = if is_err { channel.extended_data(1, &data[..]).await } else { channel.data(&data[..]).await };
                    if sent.is_err() {
                        stopped = Some("the connection ended");
                        break;
                    }
                }
                None => break,
            },
            msg = channel.wait() => if msg.is_none() {
                stopped = Some("the connection ended");
                break;
            },
            _ = tokio::time::sleep_until(deadline) => {
                stopped = Some("it ran for more than 15 minutes");
                break;
            }
        }
    }

    if let Some(why) = stopped {
        // Stop it and anything it started.
        #[cfg(windows)]
        if let Some(pid) = pid {
            let _ = tokio::process::Command::new("taskkill")
                .args(["/T", "/F", "/PID", &pid.to_string()])
                .creation_flags(0x0800_0000)
                .output()
                .await;
        }
        #[cfg(not(windows))]
        let _ = pid;
        let _ = child.kill().await;
        (rules.log)(format!("`{}` was stopped: {why}", command.name));
        let _ = channel
            .extended_data(1, format!("\nMINNOWS stopped it: {why}\n").as_bytes())
            .await;
        return finish(channel, 124).await;
    }
    let code = match child.wait().await {
        Ok(status) => status.code().unwrap_or(1),
        Err(_) => 1,
    };
    (rules.log)(format!(
        "`{}` finished with exit code {code} ({bytes} bytes of output)",
        command.name
    ));
    finish(channel, code as u32).await;
}

/// Everything showing on all screens, as a PNG.
#[cfg(windows)]
pub fn capture_screen() -> Result<Vec<u8>, String> {
    use std::ptr::null_mut;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    let (width, height, pixels) = unsafe {
        let (x, y) = (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
        );
        let (w, h) = (
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        );
        if w <= 0 || h <= 0 {
            return Err("no screen".to_string());
        }
        let screen = GetDC(null_mut());
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let before = SelectObject(memory, bitmap as _);
        let copied = BitBlt(memory, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT);
        SelectObject(memory, before);

        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h; // top row first
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        let rows = if copied != 0 {
            GetDIBits(
                memory,
                bitmap,
                0,
                h as u32,
                pixels.as_mut_ptr() as _,
                &mut info,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };
        DeleteObject(bitmap as _);
        DeleteDC(memory);
        ReleaseDC(null_mut(), screen);
        if rows == 0 {
            return Err("Windows would not hand over the picture".to_string());
        }
        (w as u32, h as u32, pixels)
    };

    // Windows gives blue, green, red, unused; a PNG wants red, green, blue.
    let mut rgb = Vec::with_capacity(pixels.len() / 4 * 3);
    for p in pixels.chunks_exact(4) {
        rgb.extend_from_slice(&[p[2], p[1], p[0]]);
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&rgb).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

#[cfg(not(windows))]
pub fn capture_screen() -> Result<Vec<u8>, String> {
    Err("screenshots are only available on Windows".to_string())
}

/// Build a list entry from what the user typed, e.g. `git status`.
pub fn new_command(
    name: &str,
    folder: &str,
    line: &str,
    extra_args: bool,
    tier: u8,
) -> Result<AllowedCommand, String> {
    let name = name.trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(
            "Give it a short name using letters, numbers and dashes, e.g. run-tests.".to_string(),
        );
    }
    let mut words = split(line)?.into_iter();
    let program_name = words.next().ok_or("Type the command, e.g. git status.")?;
    let program = find_program(&program_name).ok_or_else(|| {
        format!("MINNOWS cannot find a program called {program_name} on this PC.")
    })?;
    // A command line program would run whatever the arguments say, chained
    // commands included, so it never gets arguments from the remote side.
    let stem = program
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if extra_args
        && [
            "cmd",
            "powershell",
            "pwsh",
            "bash",
            "sh",
            "wsl",
            "wscript",
            "cscript",
            "mshta",
        ]
        .contains(&stem.as_str())
    {
        return Err(format!(
            "{stem} is a command line itself, so Muse cannot be allowed to add arguments to it."
        ));
    }
    Ok(AllowedCommand {
        name: name.to_string(),
        folder: folder.to_string(),
        program,
        args: words.collect(),
        extra_args,
        // Free-form arguments are never run unseen: every run is shown first.
        tier: if extra_args { 2 } else { tier.min(2) },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_into_words_and_quotes_keep_spaces() {
        assert_eq!(split("run test").unwrap(), ["run", "test"]);
        assert_eq!(
            split(r#"run commit -m "fix the bar" 'a b'  c"#).unwrap(),
            ["run", "commit", "-m", "fix the bar", "a b", "c"]
        );
        assert_eq!(split(r#"run x """#).unwrap(), ["run", "x", ""]);
        assert!(split(r#"run "open"#).is_err());
        // Shell marks are just text: nothing interprets them.
        assert_eq!(
            split("run a && b | c").unwrap(),
            ["run", "a", "&&", "b", "|", "c"]
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_screen_comes_back_as_a_png() {
        // Where there is no screen to capture (some test machines), skip.
        let Ok(png) = capture_screen() else { return };
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n") && png.len() > 1000);
        if let Some(to) = std::env::var_os("MINNOWS_KEEP_SCREENSHOT") {
            std::fs::write(to, &png).unwrap();
        }
    }

    #[test]
    fn a_command_with_free_arguments_always_asks() {
        let program = if cfg!(windows) { "where" } else { "ls" };
        let c = new_command("x", "P", &format!("{program} /Q -x"), true, 0).unwrap();
        assert_eq!(c.tier, 2);
        assert!(c.program.is_absolute());
        assert_eq!(c.args, ["/Q", "-x"]);
        if cfg!(windows) {
            assert!(
                new_command("x", "P", "cmd /C echo", true, 1).is_err(),
                "a shell never takes outside arguments"
            );
            assert!(new_command("x", "P", "cmd /C echo", false, 0).is_ok());
        }
        assert!(new_command("bad name", "P", program, false, 0).is_err());
        assert!(new_command("x", "P", "no-such-program-here-123", false, 0).is_err());
    }
}
