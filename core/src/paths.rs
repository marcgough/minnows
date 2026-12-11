//! Turns the paths a remote client asks for into real paths on this PC, and
//! refuses anything outside the folders the user chose to share.
//!
//! The client sees a made-up tree: `/` lists the shared folders by name, and
//! `/<name>/...` is inside one of them. Nothing else on the PC has a path.

use std::io;
use std::path::{Path, PathBuf};

use super::config::Folder;

/// Where a requested path points.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// The made-up top level that lists the shared folders.
    Root,
    /// A real path inside a shared folder.
    Real {
        path: PathBuf,
        writable: bool,
        share: String,
        ask_first: bool,
    },
}

/// Split a client path into clean parts. `..` never climbs above the top.
pub fn normalise(requested: &str) -> io::Result<Vec<String>> {
    let mut parts: Vec<String> = Vec::new();
    for part in requested.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => {
                // ':' would allow drive letters and hidden data streams.
                if name.contains(':') || name.contains('\0') {
                    return Err(denied());
                }
                parts.push(name.to_string());
            }
        }
    }
    Ok(parts)
}

/// The path as the client should see it, always starting with `/`.
pub fn display(parts: &[String]) -> String {
    format!("/{}", parts.join("/"))
}

/// Work out the real path for a client path.
///
/// `may_create` allows the last part not to exist yet (for a new file or
/// folder); everything above it must already exist inside the shared folder.
pub fn resolve(folders: &[Folder], requested: &str, may_create: bool) -> io::Result<Target> {
    let parts = normalise(requested)?;
    let Some((share_name, rest)) = parts.split_first() else {
        return Ok(Target::Root);
    };
    let folder = folders
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case(share_name))
        .ok_or_else(not_found)?;

    // The real location of the shared folder, with any links followed.
    let root = std::fs::canonicalize(&folder.path)?;
    let mut wanted = root.clone();
    for part in rest {
        wanted.push(part);
    }

    let real = match std::fs::canonicalize(&wanted) {
        Ok(real) => real,
        Err(err) if err.kind() == io::ErrorKind::NotFound && may_create && !rest.is_empty() => {
            let parent = wanted.parent().ok_or_else(denied)?;
            let name = wanted.file_name().ok_or_else(denied)?;
            let parent = std::fs::canonicalize(parent)?;
            ensure_inside(&root, &parent)?;
            parent.join(name)
        }
        Err(err) => return Err(err),
    };

    // A shortcut, link or junction inside the folder must not lead outside it.
    ensure_inside(&root, &real)?;
    Ok(Target::Real {
        path: real,
        writable: folder.writable,
        share: folder.name.clone(),
        ask_first: folder.ask_first,
    })
}

fn ensure_inside(root: &Path, path: &Path) -> io::Result<()> {
    if path.starts_with(root) {
        Ok(())
    } else {
        Err(denied())
    }
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "outside the shared folders",
    )
}

fn not_found() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "no such shared folder")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A scratch area with a shared folder and a private folder beside it.
    struct Area {
        base: PathBuf,
        folders: Vec<Folder>,
    }

    impl Area {
        fn new(tag: &str) -> Self {
            let base =
                std::env::temp_dir().join(format!("minnows-paths-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(base.join("shared/sub")).unwrap();
            fs::create_dir_all(base.join("private")).unwrap();
            fs::write(base.join("shared/a.txt"), "a").unwrap();
            fs::write(base.join("shared/sub/b.txt"), "b").unwrap();
            fs::write(base.join("private/secret.txt"), "s").unwrap();
            let folders = vec![Folder {
                name: "Shared".into(),
                path: base.join("shared"),
                writable: false,
                ask_first: false,
            }];
            Self { base, folders }
        }

        fn real(&self, requested: &str, may_create: bool) -> io::Result<PathBuf> {
            match resolve(&self.folders, requested, may_create)? {
                Target::Real { path, .. } => Ok(path),
                Target::Root => panic!("expected a real path"),
            }
        }
    }

    impl Drop for Area {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn top_level_is_the_folder_list() {
        let area = Area::new("root");
        for p in ["/", "", ".", "/..", "/../..", "\\"] {
            assert_eq!(
                resolve(&area.folders, p, false).unwrap(),
                Target::Root,
                "{p}"
            );
        }
    }

    #[test]
    fn files_inside_resolve() {
        let area = Area::new("inside");
        let root = fs::canonicalize(area.base.join("shared")).unwrap();
        assert_eq!(area.real("/Shared", false).unwrap(), root);
        assert_eq!(
            area.real("/shared/a.txt", false).unwrap(),
            root.join("a.txt")
        );
        assert_eq!(
            area.real("Shared\\sub\\b.txt", false).unwrap(),
            root.join("sub").join("b.txt")
        );
        assert_eq!(
            area.real("/Shared/sub/../a.txt", false).unwrap(),
            root.join("a.txt")
        );
    }

    #[test]
    fn dot_dot_cannot_leave_the_share() {
        let area = Area::new("dotdot");
        // `..` above the share lands on the folder list, where "private" is not a share.
        for p in [
            "/Shared/../private/secret.txt",
            "/Shared/sub/../../private/secret.txt",
            "/private/secret.txt",
        ] {
            let err = resolve(&area.folders, p, false).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::NotFound, "{p}");
        }
    }

    #[test]
    fn drive_letters_and_streams_are_refused() {
        let area = Area::new("drive");
        for p in [
            "/Shared/C:/Windows",
            "C:\\Windows\\win.ini",
            "/Shared/a.txt:hidden",
        ] {
            let err = resolve(&area.folders, p, false).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{p}");
        }
    }

    #[test]
    fn unknown_names_are_not_found() {
        let area = Area::new("unknown");
        assert_eq!(
            resolve(&area.folders, "/Other/file", false)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            resolve(&area.folders, "/Shared/missing.txt", false)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn new_files_only_under_existing_folders_inside() {
        let area = Area::new("create");
        let root = fs::canonicalize(area.base.join("shared")).unwrap();
        assert_eq!(
            area.real("/Shared/new.txt", true).unwrap(),
            root.join("new.txt")
        );
        assert_eq!(
            area.real("/Shared/sub/new.txt", true).unwrap(),
            root.join("sub").join("new.txt")
        );
        // The parent must exist.
        assert!(area.real("/Shared/nope/new.txt", true).is_err());
        // Without permission to create, a missing file stays missing.
        assert!(area.real("/Shared/new.txt", false).is_err());
    }

    #[test]
    fn a_link_pointing_outside_is_refused() {
        let area = Area::new("link");
        let link = area.base.join("shared").join("escape");
        // A junction needs no special rights on Windows.
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(area.base.join("private"))
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !made {
            eprintln!("skipped: could not create a junction here");
            return;
        }
        for p in ["/Shared/escape", "/Shared/escape/secret.txt"] {
            let err = resolve(&area.folders, p, false).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{p}");
        }
        assert!(area.real("/Shared/escape/new.txt", true).is_err());
        let _ = fs::remove_dir(&link);
    }
}
