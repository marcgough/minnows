//! Computer Access: lets the user's own Muse reach folders they choose on this
//! PC, over their private network, and ask for the few other things the user
//! has put on a list: named commands and a picture of the screen.
//!
//! Deny by default. Off until the user turns it on; nothing is shared until
//! they add a folder; nobody can connect until they add a key; nothing can be
//! run that is not on the list. Whatever needs a yes is asked on this PC.
//!
//! This crate is the engine only. The app around it (Tauri on Windows,
//! Electron on Windows and Linux) draws the windows, picks folders and shows
//! the approval question; it calls the methods on [`State`].

pub mod approvals;
pub mod commands;
pub mod config;
mod paths;
pub mod server;
mod sftp;

use std::collections::VecDeque;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

pub use approvals::{Answer, Pending};
pub use config::Screenshots;

use approvals::Approvals;
use config::{AllowedCommand, AllowedKey, Config, Folder};

/// Where each thing the remote side does is reported.
pub type Log = Arc<dyn Fn(String) + Send + Sync>;

/// What a connection is allowed, fixed for as long as the listener runs.
pub struct Rules {
    pub folders: Vec<Folder>,
    pub commands: Vec<AllowedCommand>,
    pub screenshots: Screenshots,
    pub approvals: Arc<Approvals>,
    pub log: Log,
}

/// Where Tailscale is installed on Windows.
pub const TAILSCALE_DIR: &str = r"C:\Program Files\Tailscale";
pub const TAILSCALE_SIGNUP: &str = "https://login.tailscale.com/start";
#[cfg(windows)]
pub const TAILSCALE_DOWNLOAD: &str = "https://tailscale.com/download/windows";
#[cfg(not(windows))]
pub const TAILSCALE_DOWNLOAD: &str = "https://tailscale.com/download/linux";
/// The record of everything asked for, allowed and refused. Only ever added to.
const AUDIT_FILE: &str = "audit-log.jsonl";
/// The log starts afresh past this size; the previous one is kept beside it.
const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;
/// Longest text kept for one log line.
const MAX_LOG_TEXT: usize = 600;
const KEPT_ACTIVITY: usize = 200;

#[derive(Clone, Serialize)]
struct Entry {
    /// Milliseconds since 1970, so the window can show local time.
    at: u64,
    text: String,
}

struct Inner {
    config: Config,
    running: Option<server::Running>,
    error: Option<String>,
}

pub struct State {
    pub dir: PathBuf,
    inner: tokio::sync::Mutex<Inner>,
    activity: Arc<Mutex<VecDeque<Entry>>>,
    approvals: Arc<Approvals>,
}

/// A time as text, e.g. 2026-12-09T10:11:12Z.
fn utc(ms: u64) -> String {
    let secs = ms / 1000;
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    // Days since 1970 to a date (Howard Hinnant's method).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

impl State {
    pub fn log(&self) -> Log {
        let activity = self.activity.clone();
        let file = self.dir.join(AUDIT_FILE);
        Arc::new(move |text: String| {
            let at = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            // A request quoted in the log is cut short, so a remote side cannot
            // fill the disk with one long line.
            let text = if text.chars().count() > MAX_LOG_TEXT {
                format!(
                    "{}... (cut short)",
                    text.chars().take(MAX_LOG_TEXT).collect::<String>()
                )
            } else {
                text
            };
            // The lasting record: one line added to the end of the file. A full
            // file is kept as the previous log and a new one is started.
            let line = serde_json::json!({ "at": utc(at), "text": text }).to_string();
            if std::fs::metadata(&file)
                .map(|m| m.len() > MAX_LOG_BYTES)
                .unwrap_or(false)
            {
                let _ = std::fs::rename(&file, file.with_extension("previous.jsonl"));
            }
            if let Ok(mut out) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&file)
            {
                let _ = writeln!(out, "{line}");
            }
            if let Ok(mut list) = activity.lock() {
                if list.len() >= KEPT_ACTIVITY {
                    list.pop_front();
                }
                list.push_back(Entry { at, text });
            }
        })
    }

    /// Make the listener match the saved choices: stop it, then start it again
    /// if Computer Access is on.
    async fn apply(&self) {
        let mut inner = self.inner.lock().await;
        inner.running = None; // stops the old listener and its connections
        inner.error = None;
        if !inner.config.enabled {
            return;
        }

        let ip: IpAddr = match inner.config.bind.as_deref().map(str::parse) {
            Some(Ok(ip)) => ip,
            Some(Err(_)) => {
                inner.error = Some("The saved address is not valid.".to_string());
                return;
            }
            None => server::tailscale_ip()
                .map(IpAddr::V4)
                .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        };
        let bind = SocketAddr::new(ip, inner.config.port);

        let started = match server::host_key(&self.dir) {
            Ok(key) => {
                self.approvals.set_every_time(inner.config.ask_every_time);
                let rules = Arc::new(Rules {
                    folders: inner.config.folders.clone(),
                    commands: inner.config.commands.clone(),
                    screenshots: inner.config.screenshots,
                    approvals: self.approvals.clone(),
                    log: self.log(),
                });
                server::start(bind, key, rules, &inner.config.keys).await
            }
            Err(err) => Err(err),
        };
        match started {
            Ok(running) => {
                (self.log())(format!("Computer Access is on at {}", running.addr));
                inner.running = Some(running);
            }
            Err(err) => inner.error = Some(format!("Could not start: {err}")),
        }
    }

    /// Computer Access listens on the Tailscale address. If it started before
    /// Tailscale was connected, it is listening on this PC only; once Tailscale
    /// connects (or its address changes), start it again on the new address.
    async fn follow_tailscale(&self) {
        let stale = {
            let inner = self.inner.lock().await;
            match (&inner.running, inner.config.bind.is_none()) {
                (Some(running), true) => {
                    let now = server::tailscale_ip().map(IpAddr::V4);
                    now.is_some() && now != Some(running.addr.ip())
                }
                _ => false,
            }
        };
        if stale {
            self.apply().await;
        }
    }

    /// Make a change to what is allowed. `what` goes in the record.
    async fn change(
        &self,
        what: String,
        edit: impl FnOnce(&mut Config) -> Result<(), String>,
    ) -> Result<(), String> {
        {
            let mut inner = self.inner.lock().await;
            let ready = |config: &Config| !config.folders.is_empty() && !config.keys.is_empty();
            let was_ready = ready(&inner.config);
            edit(&mut inner.config)?;
            // The moment the last piece of setup is in place, turn it on, so
            // there is no separate switch to remember.
            if !was_ready && ready(&inner.config) {
                inner.config.enabled = true;
            }
            inner
                .config
                .save(&self.dir)
                .map_err(|err| format!("Could not save the settings: {err}"))?;
        }
        (self.log())(format!("Changed on this PC: {what}"));
        self.apply().await;
        Ok(())
    }

    async fn view(&self) -> View {
        let inner = self.inner.lock().await;
        let tailscale = server::tailscale_ip();
        let host_fingerprint = server::host_key(&self.dir)
            .map(|key| server::fingerprint(key.public_key()))
            .unwrap_or_default();
        let address = inner.running.as_ref().map(|r| r.addr.to_string());
        // The message can be written before Computer Access is on: the address it
        // will use is already known. Without one Muse can reach, there is none.
        let reachable: Option<IpAddr> =
            match inner.config.bind.as_deref().map(str::parse::<IpAddr>) {
                Some(Ok(ip)) => Some(ip),
                Some(Err(_)) => None,
                None => tailscale.map(IpAddr::V4),
            }
            .filter(|ip| !ip.is_loopback());
        let port = inner.config.port;
        let instruction = reachable.map(|ip| {
            format!(
                "Please set up access to my PC through MINNOWS Computer Access. It is a file \
                 server on my Tailscale network (SFTP; nothing can be deleted). There is no \
                 command line, but `ssh <address> list` shows the named commands I allow, \
                 `run <name>` runs one, and `screenshot` returns a PNG if I have turned that \
                 on. Some things I approve on the PC first; a refusal is final.\n\n\
                 Address: {ip}\n\
                 Port: {port}\n\
                 User name: any name works\n\
                 Host key fingerprint: {host_fingerprint}\n\n\
                 1. Create an ed25519 SSH key for this if you do not have one, and reply with \
                 its public key: the single line that starts with ssh-ed25519. Never send me \
                 the private key.\n\
                 2. When I tell you it is added, connect with sftp over Tailscale and list the \
                 top level to see the folders I have shared."
            )
        });
        View {
            enabled: inner.config.enabled,
            running: inner.running.is_some(),
            address,
            tailscale: tailscale.is_some(),
            tailscale_address: tailscale.map(|ip| ip.to_string()),
            tailscale_installed: tailscale_installed(),
            folders: inner.config.folders.clone(),
            keys: inner
                .config
                .keys
                .iter()
                .map(|k| KeyView {
                    label: k.label.clone(),
                    fingerprint: server::parse_public_key(&k.public_key)
                        .map(|key| server::fingerprint(&key))
                        .unwrap_or_else(|_| "unreadable key".to_string()),
                })
                .collect(),
            host_fingerprint,
            error: inner.error.clone(),
            activity: self
                .activity
                .lock()
                .map(|list| list.iter().rev().cloned().collect())
                .unwrap_or_default(),
            instruction,
            commands: inner
                .config
                .commands
                .iter()
                .map(|c| CommandView {
                    name: c.name.clone(),
                    folder: c.folder.clone(),
                    line: commands::shown(&c.program, &c.args),
                    extra_args: c.extra_args,
                    tier: c.tier,
                })
                .collect(),
            screenshots: inner.config.screenshots,
            ask_every_time: inner.config.ask_every_time,
            session: self.approvals.session_kinds(),
            log_file: self.dir.join(AUDIT_FILE).display().to_string(),
        }
    }
}

#[derive(Serialize)]
struct CommandView {
    name: String,
    folder: String,
    line: String,
    extra_args: bool,
    tier: u8,
}

#[derive(Serialize)]
struct KeyView {
    label: String,
    fingerprint: String,
}

#[derive(Serialize)]
pub struct View {
    enabled: bool,
    running: bool,
    address: Option<String>,
    tailscale: bool,
    /// This PC's address on the Tailscale network, while it is connected.
    tailscale_address: Option<String>,
    tailscale_installed: bool,
    folders: Vec<Folder>,
    keys: Vec<KeyView>,
    host_fingerprint: String,
    error: Option<String>,
    activity: Vec<Entry>,
    instruction: Option<String>,
    commands: Vec<CommandView>,
    screenshots: Screenshots,
    ask_every_time: bool,
    /// The kinds of action approved for this session.
    session: Vec<String>,
    log_file: String,
}

impl State {
    /// Load the saved choices from `dir`. `show_approval` is called with true
    /// when a question is waiting for the user, false when it is answered.
    /// Call [`State::start`] next, inside a Tokio runtime.
    pub fn new(dir: PathBuf, show_approval: impl Fn(bool) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(State {
            approvals: Approvals::new(show_approval),
            inner: tokio::sync::Mutex::new(Inner {
                config: Config::load(&dir),
                running: None,
                error: None,
            }),
            dir,
            activity: Arc::new(Mutex::new(VecDeque::new())),
        })
    }

    /// If Computer Access was left on, start it.
    pub async fn start(&self) {
        self.apply().await;
    }

    pub fn log_file(&self) -> PathBuf {
        self.dir.join(AUDIT_FILE)
    }

    pub async fn status(&self) -> View {
        self.follow_tailscale().await;
        self.view().await
    }

    pub async fn lights(&self) -> Lights {
        let ts = server::tailscale_ip().map(IpAddr::V4);
        self.follow_tailscale().await;
        let inner = self.inner.lock().await;
        let access = match (&inner.running, inner.config.bind.is_none()) {
            (Some(running), true) => ts.is_some() && ts == Some(running.addr.ip()),
            (Some(running), false) => !running.addr.ip().is_loopback(),
            (None, _) => false,
        };
        Lights {
            tailscale: ts.is_some(),
            access,
            screenshots: access && inner.config.screenshots != Screenshots::Off,
        }
    }

    pub async fn set_enabled(&self, enabled: bool) -> Result<View, String> {
        self.change(
            format!(
                "Computer Access turned {}",
                if enabled { "on" } else { "off" }
            ),
            |config| {
                config.enabled = enabled;
                Ok(())
            },
        )
        .await?;
        Ok(self.view().await)
    }

    /// Share a folder the user picked on this PC.
    pub async fn add_folder(&self, path: PathBuf) -> Result<View, String> {
        if !path.is_absolute() || !path.is_dir() {
            return Err("That folder cannot be used.".to_string());
        }
        if path.parent().is_none() {
            return Err("Choose a folder, not a whole drive.".to_string());
        }
        self.change(format!("shared the folder {}", path.display()), |config| {
            if config.folders.iter().any(|f| f.path == path) {
                return Err("That folder is already shared.".to_string());
            }
            let name = config.free_name(&path);
            config.folders.push(Folder {
                name,
                path,
                writable: false,
                ask_first: false,
            });
            Ok(())
        })
        .await?;
        Ok(self.view().await)
    }

    pub async fn remove_folder(&self, name: String) -> Result<View, String> {
        self.change(format!("stopped sharing {name}"), |config| {
            config
                .folders
                .retain(|f| !f.name.eq_ignore_ascii_case(&name));
            // Its commands have nowhere to run, so they go too.
            config
                .commands
                .retain(|c| !c.folder.eq_ignore_ascii_case(&name));
            Ok(())
        })
        .await?;
        Ok(self.view().await)
    }

    pub async fn set_writable(&self, name: String, mode: String) -> Result<View, String> {
        let (writable, ask_first) = match mode.as_str() {
            "read" => (false, false),
            "ask" => (true, true),
            "free" => (true, false),
            _ => return Err("not a choice".to_string()),
        };
        self.change(format!("{name} set to {mode}"), |config| {
            for folder in config
                .folders
                .iter_mut()
                .filter(|f| f.name.eq_ignore_ascii_case(&name))
            {
                folder.writable = writable;
                folder.ask_first = ask_first;
            }
            Ok(())
        })
        .await?;
        Ok(self.view().await)
    }

    pub async fn add_key(&self, pasted: String) -> Result<View, String> {
        // Whatever was pasted (often Muse's whole reply), keep only the key itself.
        let (public_key, parsed) = server::find_public_key(&pasted)?;
        self.change("added a key".to_string(), |config| {
            let taken = |name: &str| config.keys.iter().any(|k| k.label == name);
            let label = std::iter::once("Muse".to_string())
                .chain((2..).map(|n| format!("Muse {n}")))
                .find(|name| !taken(name))
                .unwrap_or_else(|| "Muse".to_string());
            let already = config.keys.iter().any(|k| {
                server::parse_public_key(&k.public_key)
                    .map(|existing| existing.key_data() == parsed.key_data())
                    .unwrap_or(false)
            });
            if already {
                return Err("That key is already added.".to_string());
            }
            config.keys.push(AllowedKey { label, public_key });
            Ok(())
        })
        .await?;
        Ok(self.view().await)
    }

    pub async fn remove_key(&self, fingerprint: String) -> Result<View, String> {
        self.change(format!("removed the key {fingerprint}"), |config| {
            config.keys.retain(|k| {
                server::parse_public_key(&k.public_key)
                    .map(|key| server::fingerprint(&key) != fingerprint)
                    .unwrap_or(true)
            });
            Ok(())
        })
        .await?;
        Ok(self.view().await)
    }

    pub async fn add_command(
        &self,
        name: String,
        folder: String,
        line: String,
        extra_args: bool,
        tier: u8,
    ) -> Result<View, String> {
        let command = commands::new_command(&name, &folder, &line, extra_args, tier)?;
        let what = format!(
            "added the command {} = `{}` in {} ({})",
            command.name,
            commands::shown(&command.program, &command.args),
            command.folder,
            commands::tier_words(command.tier)
        );
        self.change(what, |config| {
            if !config
                .folders
                .iter()
                .any(|f| f.name.eq_ignore_ascii_case(&command.folder))
            {
                return Err("Choose one of the shared folders for it to run in.".to_string());
            }
            // A program Muse could rewrite would let Muse choose what runs.
            let inside = |share: &std::path::Path| match (
                std::fs::canonicalize(&command.program),
                std::fs::canonicalize(share),
            ) {
                (Ok(program), Ok(share)) => program.starts_with(share),
                _ => false,
            };
            if config.folders.iter().any(|f| inside(&f.path)) {
                return Err(
                    "That program is inside a shared folder, where Muse could change it. Use one installed elsewhere."
                        .to_string(),
                );
            }
            if config
                .commands
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case(&command.name))
            {
                return Err("There is already a command with that name.".to_string());
            }
            config.commands.push(command);
            Ok(())
        })
        .await?;
        Ok(self.view().await)
    }

    pub async fn remove_command(&self, name: String) -> Result<View, String> {
        self.change(format!("removed the command {name}"), |config| {
            config
                .commands
                .retain(|c| !c.name.eq_ignore_ascii_case(&name));
            Ok(())
        })
        .await?;
        Ok(self.view().await)
    }

    pub async fn set_command_tier(&self, name: String, tier: u8) -> Result<View, String> {
        self.change(
            format!("the command {name} now {}", commands::tier_words(tier)),
            |config| {
                for command in config
                    .commands
                    .iter_mut()
                    .filter(|c| c.name.eq_ignore_ascii_case(&name))
                {
                    // Free-form arguments are never run unseen: every run is shown first.
                    command.tier = if command.extra_args { 2 } else { tier.min(2) };
                }
                Ok(())
            },
        )
        .await?;
        Ok(self.view().await)
    }

    pub async fn set_screenshots(&self, mode: Screenshots) -> Result<View, String> {
        self.change(format!("screenshots set to {mode:?}"), |config| {
            config.screenshots = mode;
            Ok(())
        })
        .await?;
        Ok(self.view().await)
    }

    pub async fn set_every_time(&self, every_time: bool) -> Result<View, String> {
        let what = if every_time {
            "ask every time (session approvals paused)"
        } else {
            "session approvals allowed again"
        };
        self.change(what.to_string(), |config| {
            config.ask_every_time = every_time;
            Ok(())
        })
        .await?;
        Ok(self.view().await)
    }

    pub async fn forget_session(&self) -> View {
        self.approvals.forget_session();
        (self.log())("Changed on this PC: session approvals forgotten".to_string());
        self.view().await
    }

    /// The question waiting for an answer.
    pub fn pending(&self) -> Option<Pending> {
        self.approvals.pending()
    }

    /// The user's answer, given on this PC: "once", "session", anything else is no.
    pub fn answer(&self, id: u64, answer: &str) {
        let answer = match answer {
            "once" => Answer::Once,
            "session" => Answer::Session,
            _ => Answer::Deny,
        };
        self.approvals.answer(id, answer);
    }

    /// The question was closed without an answer: that is a no.
    pub fn deny_current(&self) {
        self.approvals.deny_current();
    }
}

/// What the title bar's lights show.
#[derive(Serialize)]
pub struct Lights {
    /// This PC is connected to its Tailscale network.
    pub tailscale: bool,
    /// Computer Access is on and Muse can reach it: it is listening on the
    /// address Tailscale has now (or on an address set by hand), not on this
    /// PC only.
    pub access: bool,
    /// Muse can take a screenshot: Computer Access is reachable and
    /// screenshots are not switched off.
    pub screenshots: bool,
}

/// Whether Tailscale is installed on this computer.
pub fn tailscale_installed() -> bool {
    #[cfg(windows)]
    {
        std::path::Path::new(TAILSCALE_DIR)
            .join("tailscale-ipn.exe")
            .exists()
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("PATH")
            .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join("tailscale").is_file()))
            .unwrap_or(false)
    }
}
