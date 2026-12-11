//! What the user has chosen for Computer Access, kept as a small JSON file in
//! the app's own settings folder.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 2222;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Folder {
    /// The name the remote side sees, e.g. "Documents".
    pub name: String,
    /// Where it really is on this PC.
    pub path: PathBuf,
    /// Read only unless this is set.
    #[serde(default)]
    pub writable: bool,
    /// Ask on this PC before a file is added or changed (once per session).
    #[serde(default)]
    pub ask_first: bool,
}

/// A command the user has put on the list. Nothing else can be run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AllowedCommand {
    /// What the remote side calls it, e.g. "test".
    pub name: String,
    /// The shared folder (project) it runs in.
    pub folder: String,
    /// The full path of the program, found when the command was added.
    pub program: PathBuf,
    /// The arguments it always gets.
    #[serde(default)]
    pub args: Vec<String>,
    /// Whether the remote side may add arguments of its own after those.
    #[serde(default)]
    pub extra_args: bool,
    /// 0 runs without asking, 1 asks once per session, 2 asks every time.
    pub tier: u8,
}

/// Whether the remote side may ask for a picture of the screen.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Screenshots {
    #[default]
    Off,
    /// Ask on this PC first (once per session, unless asking every time).
    Ask,
    /// Without asking.
    Free,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AllowedKey {
    pub label: String,
    /// A public key line, e.g. `ssh-ed25519 AAAA... comment`.
    pub public_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Leave empty to use the Tailscale address (or this PC only, if there is none).
    #[serde(default)]
    pub bind: Option<String>,
    #[serde(default)]
    pub folders: Vec<Folder>,
    #[serde(default)]
    pub keys: Vec<AllowedKey>,
    #[serde(default)]
    pub commands: Vec<AllowedCommand>,
    #[serde(default)]
    pub screenshots: Screenshots,
    /// Ask every time: no approval is remembered for the session.
    #[serde(default)]
    pub ask_every_time: bool,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_PORT,
            bind: None,
            folders: Vec::new(),
            keys: Vec::new(),
            commands: Vec::new(),
            screenshots: Screenshots::Off,
            ask_every_time: false,
        }
    }
}

impl Config {
    pub fn file(dir: &Path) -> PathBuf {
        dir.join("local-access.json")
    }

    pub fn load(dir: &Path) -> Self {
        let file = Self::file(dir);
        let Ok(text) = std::fs::read_to_string(&file) else {
            return Self::default();
        };
        match serde_json::from_str(&text) {
            Ok(config) => config,
            Err(_) => {
                // Keep the unreadable file, so the next save does not wipe out
                // what was in it. Everything starts off, which is the safe side.
                let _ = std::fs::copy(&file, file.with_extension("json.unreadable"));
                Self::default()
            }
        }
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        // Write beside it first, then swap, so a crash never leaves half a file.
        let file = Self::file(dir);
        let fresh = file.with_extension("json.new");
        std::fs::write(&fresh, text)?;
        std::fs::rename(&fresh, &file)
    }

    /// A name for a newly shared folder that does not clash with existing ones.
    pub fn free_name(&self, path: &Path) -> String {
        let base: String = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Folder".to_string())
            .chars()
            .map(|c| {
                if matches!(c, '/' | '\\' | ':') {
                    '-'
                } else {
                    c
                }
            })
            .collect();
        let taken = |name: &str| {
            self.folders
                .iter()
                .any(|f| f.name.eq_ignore_ascii_case(name))
        };
        if !taken(&base) {
            return base;
        }
        (2..)
            .map(|n| format!("{base} {n}"))
            .find(|name| !taken(name))
            .unwrap_or(base)
    }
}
