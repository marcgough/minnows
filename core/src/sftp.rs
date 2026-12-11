//! The file-transfer side: answers each request from the remote client, but
//! only for paths inside the shared folders, and only writes where the user
//! allowed it (asking first where they chose that). Deleting is never allowed.

use std::collections::HashMap;
use std::io::{self, SeekFrom};
use std::sync::Arc;

use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString, Status,
    StatusCode, Version,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use super::approvals::Ask;
use super::paths::{self, Target};
use super::{Log, Rules};

/// The most one read request may return.
const MAX_READ: u32 = 256 * 1024;
/// How many files and folder listings one connection may hold open.
const MAX_HANDLES: usize = 64;

enum Open {
    /// A folder listing; handed over in one go, then empty.
    Dir(Option<Vec<File>>),
    File {
        file: tokio::fs::File,
        writable: bool,
    },
}

pub struct Session {
    rules: Arc<Rules>,
    who: String,
    log: Log,
    handles: HashMap<String, Open>,
    next: u64,
}

impl Session {
    pub fn new(rules: Arc<Rules>, who: String) -> Self {
        Self {
            log: rules.log.clone(),
            rules,
            who,
            handles: HashMap::new(),
            next: 0,
        }
    }

    fn resolve(&self, path: &SftpString, may_create: bool) -> Result<Target, StatusCode> {
        paths::resolve(&self.rules.folders, path, may_create).map_err(status)
    }

    /// Where the user chose "ask first", get their yes before a change. One
    /// yes can cover every change in that folder for the session.
    async fn may_change(&self, target: &Target, what: &str, shown: &str) -> bool {
        let Target::Real {
            path,
            share,
            ask_first: true,
            ..
        } = target
        else {
            return true;
        };
        let note = match std::fs::metadata(path) {
            Ok(meta) if meta.is_file() => format!(
                "{what}. Replaces or changes the file that is there now ({} bytes).",
                meta.len()
            ),
            Ok(_) => format!("{what}."),
            Err(_) => format!("{what}. Nothing is there yet."),
        };
        let outcome = self
            .rules
            .approvals
            .check(
                &format!("write:{}", share.to_lowercase()),
                Ask {
                    who: self.who.clone(),
                    what: format!("Change files in {share}"),
                    project: share.clone(),
                    exact: shown.to_string(),
                    folder: path.parent().unwrap_or(path).display().to_string(),
                    note,
                    tier: 1,
                },
            )
            .await;
        if !outcome.allowed() {
            (self.log)(format!("Refused a change to {shown} ({})", outcome.words()));
        }
        outcome.allowed()
    }

    fn keep(&mut self, open: Open) -> Result<SftpHandle, StatusCode> {
        if self.handles.len() >= MAX_HANDLES {
            return Err(StatusCode::Failure);
        }
        self.next += 1;
        let key = format!("h{}", self.next);
        self.handles.insert(key.clone(), open);
        Ok(SftpHandle::from(key))
    }

    fn shown(path: &SftpString) -> String {
        match paths::normalise(path.as_ref()) {
            Ok(parts) => paths::display(&parts),
            Err(_) => "(refused path)".to_string(),
        }
    }
}

fn key(handle: &SftpHandle) -> String {
    String::from_utf8_lossy(handle.as_bytes()).into_owned()
}

fn status(err: io::Error) -> StatusCode {
    match err.kind() {
        io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".to_string(),
        language_tag: "en-US".to_string(),
    }
}

fn folder_attrs() -> FileAttributes {
    let mut attrs = FileAttributes {
        size: Some(0),
        permissions: Some(0o555),
        ..Default::default()
    };
    attrs.set_dir(true);
    attrs
}

impl russh_sftp::server::Handler for Session {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let parts = paths::normalise(&path).map_err(status)?;
        Ok(Name {
            id,
            files: vec![File::dummy(paths::display(&parts))],
        })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let attrs = match self.resolve(&path, false)? {
            Target::Root => folder_attrs(),
            Target::Real { path, .. } => {
                let meta = tokio::fs::metadata(&path).await.map_err(status)?;
                FileAttributes::from(&meta)
            }
        };
        Ok(Attrs { id, attrs })
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        // Links were already followed and checked, so this is the same answer.
        self.stat(id, path).await
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        match self.handles.get(&key(&handle)) {
            Some(Open::File { file, .. }) => {
                let meta = file.metadata().await.map_err(status)?;
                Ok(Attrs {
                    id,
                    attrs: FileAttributes::from(&meta),
                })
            }
            Some(Open::Dir(_)) => Ok(Attrs {
                id,
                attrs: folder_attrs(),
            }),
            None => Err(StatusCode::Failure),
        }
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        let files = match self.resolve(&path, false)? {
            Target::Root => self
                .rules
                .folders
                .iter()
                .map(|f| File::new(f.name.clone(), folder_attrs()))
                .collect(),
            Target::Real { path: real, .. } => {
                let mut files = Vec::new();
                let mut entries = tokio::fs::read_dir(&real).await.map_err(status)?;
                while let Some(entry) = entries.next_entry().await.map_err(status)? {
                    let Ok(meta) = entry.metadata().await else {
                        continue;
                    };
                    let name = entry.file_name().to_string_lossy().into_owned();
                    files.push(File::new(name, FileAttributes::from(&meta)));
                }
                files
            }
        };
        (self.log)(format!("Listed {}", Self::shown(&path)));
        let handle = self.keep(Open::Dir(Some(files)))?;
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        match self.handles.get_mut(&key(&handle)) {
            Some(Open::Dir(files)) => match files.take() {
                Some(files) if !files.is_empty() => Ok(Name { id, files }),
                _ => Err(StatusCode::Eof),
            },
            _ => Err(StatusCode::Failure),
        }
    }

    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let wants_write = pflags.intersects(
            OpenFlags::WRITE | OpenFlags::APPEND | OpenFlags::CREATE | OpenFlags::TRUNCATE,
        );
        let target = self.resolve(&filename, pflags.contains(OpenFlags::CREATE))?;
        let Target::Real { path, writable, .. } = target.clone() else {
            return Err(StatusCode::PermissionDenied);
        };
        if wants_write && !writable {
            (self.log)(format!(
                "Refused a write to {} (read only)",
                Self::shown(&filename)
            ));
            return Err(StatusCode::PermissionDenied);
        }
        if wants_write
            && !self
                .may_change(&target, "Write a file", &Self::shown(&filename))
                .await
        {
            return Err(StatusCode::PermissionDenied);
        }

        let mut options = tokio::fs::OpenOptions::new();
        options.read(pflags.contains(OpenFlags::READ) || !wants_write);
        if wants_write {
            options
                .write(true)
                .append(pflags.contains(OpenFlags::APPEND))
                .truncate(pflags.contains(OpenFlags::TRUNCATE));
            if pflags.contains(OpenFlags::EXCLUDE) {
                options.create_new(true);
            } else {
                options.create(pflags.contains(OpenFlags::CREATE));
            }
        }
        let file = options.open(&path).await.map_err(status)?;
        if file.metadata().await.map_err(status)?.is_dir() {
            return Err(StatusCode::Failure);
        }

        let what = if wants_write { "Wrote" } else { "Read" };
        (self.log)(format!("{what} {}", Self::shown(&filename)));
        let handle = self.keep(Open::File {
            file,
            writable: wants_write,
        })?;
        Ok(Handle { id, handle })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let Some(Open::File { file, .. }) = self.handles.get_mut(&key(&handle)) else {
            return Err(StatusCode::Failure);
        };
        file.seek(SeekFrom::Start(offset)).await.map_err(status)?;
        let mut data = vec![0u8; len.min(MAX_READ) as usize];
        let mut filled = 0;
        while filled < data.len() {
            let n = file.read(&mut data[filled..]).await.map_err(status)?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(filled);
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let Some(Open::File { file, writable }) = self.handles.get_mut(&key(&handle)) else {
            return Err(StatusCode::Failure);
        };
        if !*writable {
            return Err(StatusCode::PermissionDenied);
        }
        file.seek(SeekFrom::Start(offset)).await.map_err(status)?;
        file.write_all(&data).await.map_err(status)?;
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        if let Some(Open::File {
            mut file,
            writable: true,
        }) = self.handles.remove(&key(&handle))
        {
            file.flush().await.map_err(status)?;
        }
        Ok(ok(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let target = self.resolve(&path, true)?;
        if matches!(target, Target::Real { writable: true, .. })
            && !self
                .may_change(&target, "Make a new folder", &Self::shown(&path))
                .await
        {
            return Err(StatusCode::PermissionDenied);
        }
        match target {
            Target::Real {
                path: real,
                writable: true,
                ..
            } => {
                tokio::fs::create_dir(&real).await.map_err(status)?;
                (self.log)(format!("Made folder {}", Self::shown(&path)));
                Ok(ok(id))
            }
            _ => {
                (self.log)(format!(
                    "Refused a new folder at {} (read only)",
                    Self::shown(&path)
                ));
                Err(StatusCode::PermissionDenied)
            }
        }
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: SftpString,
        newpath: SftpString,
    ) -> Result<Status, Self::Error> {
        // A shared folder itself stays where it is: only things inside it move.
        let is_top = |p: &str| !p.trim_matches(['/', '\\']).contains(['/', '\\']);
        if is_top(&oldpath) {
            (self.log)(format!(
                "Refused to move the shared folder {}",
                Self::shown(&oldpath)
            ));
            return Err(StatusCode::PermissionDenied);
        }
        let from = self.resolve(&oldpath, false)?;
        let to = self.resolve(&newpath, true)?;
        if matches!(
            (&from, &to),
            (
                Target::Real { writable: true, .. },
                Target::Real { writable: true, .. }
            )
        ) {
            let shown = format!("{} -> {}", Self::shown(&oldpath), Self::shown(&newpath));
            let same = matches!((&from, &to), (Target::Real { share: a, .. }, Target::Real { share: b, .. }) if a == b);
            if !(self.may_change(&from, "Rename or move", &shown).await
                && (same || self.may_change(&to, "Rename or move", &shown).await))
            {
                return Err(StatusCode::PermissionDenied);
            }
        }
        match (from, to) {
            (
                Target::Real {
                    path: from,
                    writable: true,
                    ..
                },
                Target::Real {
                    path: to,
                    writable: true,
                    ..
                },
            ) => {
                // Never replace something that is already there.
                if tokio::fs::try_exists(&to).await.map_err(status)? {
                    return Err(StatusCode::Failure);
                }
                tokio::fs::rename(&from, &to).await.map_err(status)?;
                (self.log)(format!(
                    "Renamed {} to {}",
                    Self::shown(&oldpath),
                    Self::shown(&newpath)
                ));
                Ok(ok(id))
            }
            _ => {
                (self.log)(format!(
                    "Refused a rename of {} (read only)",
                    Self::shown(&oldpath)
                ));
                Err(StatusCode::PermissionDenied)
            }
        }
    }

    async fn remove(&mut self, _id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        (self.log)(format!("Refused to delete {}", Self::shown(&filename)));
        Err(StatusCode::PermissionDenied)
    }

    async fn rmdir(&mut self, _id: u32, path: SftpString) -> Result<Status, Self::Error> {
        (self.log)(format!("Refused to delete {}", Self::shown(&path)));
        Err(StatusCode::PermissionDenied)
    }

    // Upload tools set dates and permissions after copying. Accept and ignore,
    // so an upload into a writable folder is not reported as failed.
    async fn setstat(
        &mut self,
        id: u32,
        path: SftpString,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        match self.resolve(&path, false)? {
            Target::Real { writable: true, .. } => Ok(ok(id)),
            _ => Err(StatusCode::PermissionDenied),
        }
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: SftpHandle,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        match self.handles.get(&key(&handle)) {
            Some(Open::File { writable: true, .. }) => Ok(ok(id)),
            _ => Err(StatusCode::PermissionDenied),
        }
    }
}
