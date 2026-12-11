//! The listening side: accepts a connection only from the private network and
//! only with a key the user added. It offers file transfer, plus the few
//! requests in `commands`. There is no command line, no password sign-in and
//! no port forwarding.

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use russh::keys::ssh_key::{HashAlg, LineEnding};
use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};

/// At most this many connections are open at once.
const MAX_CONNECTIONS: usize = 16;

use super::config::AllowedKey;
use super::{commands, sftp, Rules};

/// A running listener. Dropping it, or calling `stop`, ends it and every
/// connection it accepted.
pub struct Running {
    pub addr: SocketAddr,
    stop: watch::Sender<bool>,
}

impl Running {
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

/// This PC's Tailscale address, if it has one (Tailscale uses 100.64.0.0/10).
pub fn tailscale_ip() -> Option<Ipv4Addr> {
    if_addrs::get_if_addrs()
        .ok()?
        .into_iter()
        .find_map(|iface| match iface.ip() {
            IpAddr::V4(ip) if is_tailnet(ip) => Some(ip),
            _ => None,
        })
}

fn is_tailnet(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

/// Callers must come from this PC or from the private network.
fn caller_allowed(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(ip) => ip.is_loopback() || is_tailnet(ip),
        IpAddr::V6(ip) => ip.is_loopback(),
    }
}

/// Load this PC's identity key for the file server, making one the first time.
pub fn host_key(dir: &std::path::Path) -> io::Result<PrivateKey> {
    let file = dir.join("local-access-host-key");
    if let Ok(text) = std::fs::read_to_string(&file) {
        if let Ok(key) = PrivateKey::from_openssh(&text) {
            return Ok(key);
        }
    }
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).map_err(io::Error::other)?;
    let text = key.to_openssh(LineEnding::LF).map_err(io::Error::other)?;
    std::fs::create_dir_all(dir)?;
    std::fs::write(&file, text.as_bytes())?;
    Ok(key)
}

pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

pub fn parse_public_key(line: &str) -> Result<PublicKey, String> {
    PublicKey::from_openssh(line.trim())
        .map_err(|_| "That does not look like an SSH public key.".to_string())
}

/// Find an SSH public key anywhere in pasted text (a whole chat reply, a code
/// block, a line with quotes round it) and give it back as one clean line.
pub fn find_public_key(text: &str) -> Result<(String, PublicKey), String> {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '“' | '”' | '<' | '>'))
        .filter(|word| !word.is_empty())
        .collect();
    for pair in words.windows(2) {
        let kind = pair[0].trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
        if !(kind.starts_with("ssh-") || kind.starts_with("ecdsa-sha2-") || kind.starts_with("sk-"))
        {
            continue;
        }
        let blob: String = pair[1]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
            .collect();
        if !blob.starts_with("AAAA") {
            continue;
        }
        let line = format!("{kind} {blob}");
        if let Ok(key) = PublicKey::from_openssh(&line) {
            return Ok((line, key));
        }
    }
    if text.contains("PRIVATE KEY") {
        return Err(
            "That is a private key, which should never be shared. Ask Muse for its \
                    public key: one line that starts with ssh-ed25519."
                .to_string(),
        );
    }
    Err("No key found in that text. Look for one line that starts with ssh-ed25519.".to_string())
}

pub async fn start(
    bind: SocketAddr,
    host_key: PrivateKey,
    rules: Arc<Rules>,
    keys: &[AllowedKey],
) -> io::Result<Running> {
    let log = rules.log.clone();
    let allowed: Vec<(String, PublicKey)> = keys
        .iter()
        .filter_map(|k| Some((k.label.clone(), parse_public_key(&k.public_key).ok()?)))
        .collect();

    let config = Arc::new(russh::server::Config {
        methods: MethodSet::from(&[MethodKind::PublicKey][..]),
        keys: vec![host_key],
        auth_rejection_time: Duration::from_secs(2),
        auth_rejection_time_initial: Some(Duration::ZERO),
        max_auth_attempts: 4,
        inactivity_timeout: Some(Duration::from_secs(30 * 60)),
        ..Default::default()
    });

    // After a change the previous listener is told to stop, but it lets go of
    // the port a moment later. Wait briefly for that instead of failing.
    let mut tries = 0;
    let listener = loop {
        match TcpListener::bind(bind).await {
            Ok(listener) => break listener,
            Err(err) if err.kind() == io::ErrorKind::AddrInUse && tries < 30 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(err) => return Err(err),
        }
    };
    let addr = listener.local_addr()?;
    let (stop, mut stopped) = watch::channel(false);
    let allowed = Arc::new(allowed);
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));

    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = stopped.changed() => break,
                accepted = listener.accept() => accepted,
            };
            let Ok((socket, peer)) = accepted else {
                // Out of sockets or similar: pause rather than spin.
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            };
            if !caller_allowed(peer.ip()) {
                log(format!(
                    "Refused a connection from {} (not on the private network)",
                    peer.ip()
                ));
                continue;
            }
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                log(format!(
                    "Refused a connection from {} (too many open already)",
                    peer.ip()
                ));
                continue;
            };

            let handler = Client {
                peer: peer.ip(),
                rules: rules.clone(),
                allowed: allowed.clone(),
                log: log.clone(),
                channels: HashMap::new(),
                requests: HashSet::new(),
                who: None,
            };
            let config = config.clone();
            let mut stopped = stopped.clone();
            tokio::spawn(async move {
                let _slot = slot;
                let Ok(session) = russh::server::run_stream(config, socket, handler).await else {
                    return;
                };
                let handle = session.handle();
                tokio::select! {
                    _ = stopped.changed() => {
                        let _ = handle
                            .disconnect(russh::Disconnect::ByApplication, "Computer Access was turned off".into(), "".into())
                            .await;
                    }
                    _ = session => {}
                }
            });
        }
    });

    Ok(Running { addr, stop })
}

struct Client {
    peer: IpAddr,
    rules: Arc<Rules>,
    allowed: Arc<Vec<(String, PublicKey)>>,
    log: super::Log,
    channels: HashMap<ChannelId, Channel<Msg>>,
    /// Channels answering a request; these close themselves when done.
    requests: HashSet<ChannelId>,
    who: Option<String>,
}

impl russh::server::Handler for Client {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        _user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let offered = key.public_key.key_data();
        match self.allowed.iter().find(|(_, k)| k.key_data() == offered) {
            Some((label, _)) => {
                (self.log)(format!("Connected: {label} from {}", self.peer));
                self.who = Some(label.clone());
                Ok(Auth::Accept)
            }
            None => {
                (self.log)(format!("Refused an unknown key from {}", self.peer));
                Ok(Auth::reject())
            }
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match (name, self.channels.remove(&channel_id)) {
            ("sftp", Some(channel)) => {
                session.channel_success(channel_id)?;
                let who = self.who.clone().unwrap_or_default();
                let files = sftp::Session::new(self.rules.clone(), who);
                russh_sftp::server::run(channel.into_stream(), files).await;
            }
            _ => session.channel_failure(channel_id)?,
        }
        Ok(())
    }

    // There is no command line.
    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        (self.log)("Refused a command line request (there is none)".to_string());
        session.channel_failure(channel)?;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel_id: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some(channel) = self.channels.remove(&channel_id) else {
            session.channel_failure(channel_id)?;
            return Ok(());
        };
        session.channel_success(channel_id)?;
        self.requests.insert(channel_id);
        let line = String::from_utf8_lossy(data).trim().to_string();
        let who = self.who.clone().unwrap_or_default();
        tokio::spawn(commands::handle(self.rules.clone(), who, line, channel));
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        // A request has no input, so its end of input is not the end of it.
        if !self.requests.contains(&channel) {
            session.close(channel)?;
        }
        Ok(())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Some(label) = &self.who {
            (self.log)(format!("Disconnected: {label}"));
        }
    }
}

/// End-to-end check with the real `sftp` and `ssh` programs that ship with
/// Windows. Skipped if they are not installed. Windows only: the listed
/// commands are `cmd` and a batch file, as they are for Windows users.
#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// A path for an sftp batch script. Windows sftp reads a backslash in a
    /// `put` path as an escape, and both systems accept forward slashes.
    fn local(path: &std::path::Path) -> String {
        path.display().to_string().replace('\\', "/")
    }
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Mutex;

    use crate::approvals::{Answer, Approvals};
    use crate::config::{Folder, Screenshots};
    use crate::Log;

    fn have(tool: &str) -> bool {
        Command::new(tool).arg("-V").output().is_ok()
    }

    fn new_key(dir: &Path, name: &str) -> (PathBuf, String) {
        let file = dir.join(name);
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", name, "-f"])
            .arg(&file)
            .status()
            .unwrap();
        assert!(made.success(), "ssh-keygen failed");
        // The ssh client refuses a private key that other accounts can read.
        if cfg!(windows) {
            let me = std::env::var("USERNAME").unwrap_or_default();
            let _ = Command::new("icacls")
                .arg(&file)
                .args(["/inheritance:r", "/grant:r", &format!("{me}:F")])
                .output();
        }
        let public = fs::read_to_string(file.with_extension("pub")).unwrap();
        (file, public)
    }

    fn client(tool: &str, port: u16, key: &Path) -> Command {
        let mut cmd = Command::new(tool);
        cmd.args([
            "-o",
            "StrictHostKeyChecking=no",
            "-o",
            "BatchMode=yes",
            "-o",
            "IdentitiesOnly=yes",
        ])
        .args([
            "-o",
            if cfg!(windows) {
                "UserKnownHostsFile=NUL"
            } else {
                "UserKnownHostsFile=/dev/null"
            },
        ])
        .args(["-o", "LogLevel=ERROR"])
        .arg(if tool == "sftp" { "-P" } else { "-p" })
        .arg(port.to_string())
        .arg("-i")
        .arg(key);
        cmd
    }

    #[test]
    fn a_key_is_found_inside_a_pasted_chat_reply() {
        let dir = std::env::temp_dir().join(format!("minnows-find-key-{}", std::process::id()));
        let line = host_key(&dir).unwrap().public_key().to_openssh().unwrap();
        let _ = fs::remove_dir_all(&dir);
        let mut parts = line.split_whitespace();
        let clean = format!("{} {}", parts.next().unwrap(), parts.next().unwrap());

        let reply = format!("Sure! Here is my public key:\n\n```\n{clean} agent@muse\n```\n\nLet me know when it is added.");
        assert_eq!(find_public_key(&reply).unwrap().0, clean);
        assert_eq!(
            find_public_key(&format!("**Key:** `{clean}`.")).unwrap().0,
            clean
        );
        assert_eq!(find_public_key(&format!("  {clean}\r\n")).unwrap().0, clean);

        assert!(find_public_key("ssh-ed25519 is the kind of key I use").is_err());
        let private = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk=\n-----END OPENSSH PRIVATE KEY-----";
        assert!(find_public_key(private)
            .unwrap_err()
            .contains("private key"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn real_client_gets_files_only_inside_shared_folders() {
        if !(have("sftp") && have("ssh") && have("ssh-keygen")) {
            eprintln!("skipped: sftp, ssh or ssh-keygen is not installed");
            return;
        }

        let base = std::env::temp_dir().join(format!("minnows-e2e-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for dir in ["ro/sub", "rw", "ask", "private", "out", "keys"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        fs::write(base.join("ro/hello.txt"), "hello from the PC").unwrap();
        fs::write(base.join("private/secret.txt"), "secret").unwrap();
        fs::write(base.join("out/upload.txt"), "sent by the client").unwrap();
        let junction = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(base.join("ro").join("escape"))
            .arg(base.join("private"))
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);

        let (good_key, good_public) = new_key(&base.join("keys"), "good");
        let (bad_key, _) = new_key(&base.join("keys"), "bad");

        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let log: Log = {
            let seen = seen.clone();
            Arc::new(move |line| seen.lock().unwrap().push(line))
        };
        let folders = vec![
            Folder {
                name: "RO".into(),
                path: base.join("ro"),
                writable: false,
                ask_first: false,
            },
            Folder {
                name: "RW".into(),
                path: base.join("rw"),
                writable: true,
                ask_first: false,
            },
            Folder {
                name: "ASK".into(),
                path: base.join("ask"),
                writable: true,
                ask_first: true,
            },
        ];
        // The commands on the list: one free, one that asks every time, one
        // that takes arguments from the client.
        let echo = |name: &str, word: &str, extra_args: bool, tier: u8| {
            commands::new_command(name, "RO", &format!("cmd /C echo {word}"), extra_args, tier)
                .unwrap()
        };
        let mut listed = vec![
            echo("hello", "free-ran", false, 0),
            echo("deploy", "deploy-ran", false, 2),
        ];
        // A batch file, as npm and wrangler are on Windows.
        fs::write(base.join("say.cmd"), "@echo said %*\r\n").unwrap();
        listed.push(
            commands::new_command(
                "say",
                "RO",
                &format!("\"{}\"", base.join("say.cmd").display()),
                true,
                1,
            )
            .unwrap(),
        );
        listed.push(commands::new_command("where", "RO", "cmd /C cd", false, 0).unwrap());
        listed.push(commands::new_command("fail", "RO", "cmd /C exit 3", false, 0).unwrap());
        // Listed as free, but in a folder Muse can change: it must ask anyway.
        listed
            .push(commands::new_command("risky", "RW", "cmd /C echo risky-ran", false, 0).unwrap());
        let approvals = Approvals::new(|_| {});
        // The person at the PC: says yes to "say", and no to everything else.
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        {
            let (approvals, asked) = (approvals.clone(), asked.clone());
            tokio::spawn(async move {
                loop {
                    if let Some(p) = approvals.pending() {
                        asked.lock().unwrap().push(format!(
                            "{} | {} | {} | tier {} | {}",
                            p.ask.what, p.ask.exact, p.ask.folder, p.ask.tier, p.ask.note
                        ));
                        let yes = p.ask.what.contains("\"say\"");
                        approvals.answer(p.id, if yes { Answer::Once } else { Answer::Deny });
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            });
        }
        let rules = Arc::new(Rules {
            folders,
            commands: listed,
            screenshots: Screenshots::Off,
            approvals,
            log,
        });
        let keys = [AllowedKey {
            label: "test".into(),
            public_key: good_public,
        }];
        let host = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
        let running = start("127.0.0.1:0".parse().unwrap(), host, rules, &keys)
            .await
            .unwrap();
        let port = running.addr.port();

        // Lines starting with '-' may fail without stopping the batch.
        let out = base.join("out");
        let batch = [
            "ls /".to_string(),
            format!("get /RO/hello.txt \"{}\"", local(&out.join("hello.txt"))),
            format!("-put \"{}\" /RO/up.txt", local(&out.join("upload.txt"))),
            format!("put \"{}\" /RW/up.txt", local(&out.join("upload.txt"))),
            "-rm /RW/up.txt".to_string(),
            format!(
                "-get /RO/escape/secret.txt \"{}\"",
                local(&out.join("leak1.txt"))
            ),
            format!(
                "-get /RO/../../private/secret.txt \"{}\"",
                local(&out.join("leak2.txt"))
            ),
            format!(
                "-get /private/secret.txt \"{}\"",
                local(&out.join("leak3.txt"))
            ),
            "mkdir /RW/newdir".to_string(),
            "-rmdir /RW/newdir".to_string(),
            "rename /RW/up.txt /RW/renamed.txt".to_string(),
            "-rename /RW /RO/moved".to_string(),
            format!("-put \"{}\" /ASK/up.txt", local(&out.join("upload.txt"))),
        ]
        .join("\n");
        fs::write(base.join("batch.txt"), batch).unwrap();

        let (base2, good2, bad2) = (base.clone(), good_key.clone(), bad_key.clone());
        let (listing, exec_refused, stranger_refused, ran) =
            tokio::task::spawn_blocking(move || {
                let listing = client("sftp", port, &good2)
                    .arg("-b")
                    .arg(base2.join("batch.txt"))
                    .arg("muse@127.0.0.1")
                    .output()
                    .unwrap();
                let exec = client("ssh", port, &good2)
                    .args(["muse@127.0.0.1", "whoami"])
                    .output()
                    .unwrap();
                let stranger = client("sftp", port, &bad2)
                    .arg("-b")
                    .arg(base2.join("batch.txt"))
                    .arg("muse@127.0.0.1")
                    .output()
                    .unwrap();
                let ran: Vec<(String, Option<i32>, String)> = [
                    "list",
                    "run hello",
                    "run where",
                    "run fail",
                    "run deploy",
                    "run say one \"two words\" && whoami",
                    "run hello extra",
                    "run nothing",
                    "screenshot",
                    "run hello; whoami",
                    "run risky",
                ]
                .iter()
                .map(|request| {
                    let o = client("ssh", port, &good2)
                        .args(["muse@127.0.0.1", request])
                        .output()
                        .unwrap();
                    (
                        request.to_string(),
                        o.status.code(),
                        String::from_utf8_lossy(&o.stdout).trim().to_string(),
                    )
                })
                .collect();
                (
                    listing,
                    !exec.status.success() && exec.stdout.is_empty(),
                    !stranger.status.success(),
                    ran,
                )
            })
            .await
            .unwrap();

        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&listing.stdout),
            String::from_utf8_lossy(&listing.stderr)
        );
        let log_text = seen.lock().unwrap().join("\n");
        let asked = asked.lock().unwrap().join("\n");
        let context = format!("--- client ---\n{text}\n--- requests ---\n{ran:#?}\n--- asked ---\n{asked}\n--- activity ---\n{log_text}");

        // Requests: only what is on the list runs, as listed, where listed.
        let got = |request: &str| {
            ran.iter()
                .find(|r| r.0 == request)
                .map(|r| (r.1, r.2.as_str()))
                .unwrap()
        };
        assert!(
            got("list").1.contains("hello") && got("list").1.contains("asks every time"),
            "{context}"
        );
        assert_eq!(got("run hello"), (Some(0), "free-ran"), "{context}");
        let ro = fs::canonicalize(base.join("ro")).unwrap();
        assert!(
            got("run where")
                .1
                .eq_ignore_ascii_case(ro.to_str().unwrap().trim_start_matches(r"\\?\")),
            "runs in its folder\n{context}"
        );
        assert_eq!(
            got("run fail").0,
            Some(3),
            "the exit code comes back\n{context}"
        );
        assert_eq!(
            got("run deploy"),
            (Some(126), ""),
            "a denied command does not run\n{context}"
        );
        let said = got("run say one \"two words\" && whoami");
        assert!(
            said.0 == Some(0)
                && said.1.starts_with("said one \"two words\"")
                && said.1.ends_with("whoami")
                && said.1.lines().count() == 1,
            "arguments are passed as text, never interpreted\n{context}"
        );
        for refused in [
            "run hello extra",
            "run nothing",
            "screenshot",
            "run hello; whoami",
            "run risky",
        ] {
            assert_eq!(
                got(refused),
                (Some(126), ""),
                "{refused} must be refused\n{context}"
            );
        }
        assert!(
            !asked.contains("free-ran"),
            "tier 0 does not ask\n{context}"
        );
        assert!(
            asked.contains("deploy-ran") && asked.contains("tier 2"),
            "tier 2 asks, showing the exact command\n{context}"
        );
        assert!(
            asked.contains("say.cmd one \"two words\" && whoami"),
            "the question shows every argument\n{context}"
        );
        assert!(
            asked.contains("risky-ran") && asked.contains("may run something Muse wrote"),
            "a command where Muse can change files asks every time, with a warning\n{context}"
        );
        assert!(
            base.join("rw").is_dir() && log_text.contains("Refused to move the shared folder"),
            "a shared folder cannot be moved\n{context}"
        );
        assert!(
            asked.contains("Change files in ASK"),
            "a write to an ask-first folder asks\n{context}"
        );
        assert!(
            !base.join("ask/up.txt").exists(),
            "a denied write does not happen\n{context}"
        );
        assert!(
            log_text.contains("that command is not on the list"),
            "{context}"
        );

        // What must work.
        assert!(
            text.contains("RO") && text.contains("RW"),
            "top level lists the shares\n{context}"
        );
        assert_eq!(
            fs::read_to_string(out.join("hello.txt")).unwrap_or_default(),
            "hello from the PC",
            "download from a read-only share\n{context}"
        );
        assert_eq!(
            fs::read_to_string(base.join("rw/renamed.txt")).unwrap_or_default(),
            "sent by the client",
            "upload then rename in a writable share\n{context}"
        );
        assert!(
            base.join("rw/newdir").is_dir(),
            "new folder in a writable share\n{context}"
        );

        // What must be refused.
        assert!(
            !base.join("ro/up.txt").exists(),
            "no upload into a read-only share\n{context}"
        );
        for leak in ["leak1.txt", "leak2.txt", "leak3.txt"] {
            assert!(
                !out.join(leak).exists(),
                "{leak}: nothing outside the shares may be read\n{context}"
            );
        }
        assert!(exec_refused, "running a command must be refused\n{context}");
        assert!(
            stranger_refused,
            "an unknown key must be refused\n{context}"
        );
        assert!(
            log_text.contains("Refused to delete"),
            "deletes are refused and logged\n{context}"
        );
        assert!(log_text.contains("Refused an unknown key"), "{context}");
        assert!(
            junction || !cfg!(windows),
            "could not create the test junction"
        );
        if !junction {
            eprintln!("note: could not create a junction, so the link escape was not exercised");
        }

        running.stop();
        let _ = fs::remove_dir(base.join("ro").join("escape"));
        let _ = fs::remove_dir_all(&base);
    }
}
