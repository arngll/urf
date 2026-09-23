// SPDX-License-Identifier: MIT

//! SFTP subsystem handler for the SSH server.
//!
//! Presents the BBS message store as a read-only virtual filesystem,
//! reusing the same directory layout as the FTP server:
//!
//! ```text
//! /                           root
//! /bulletins/                 bulletin categories
//! /bulletins/<CATEGORY>/      bulletins in category
//! /bulletins/<CATEGORY>/<id>_<subject>.txt
//! /personal/                  personal messages for logged-in user
//! /personal/<id>_<subject>.txt
//! ```

use std::collections::HashMap;
use std::path::Path;

use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode, Version,
};

use crate::store::message;
use crate::types::message::Id as MsgId;
use crate::types::station;

use crate::apps::ftp;

/// Maximum number of messages to list per directory.
const DIR_LIST_LIMIT: usize = 10_000;

/// State for an open SFTP handle.
enum OpenHandle {
    /// An open directory with cached file entries and read position.
    Dir { entries: Vec<File>, done: bool },
    /// An open file with rendered content.
    File { data: Vec<u8> },
}

/// SFTP session handler backed by the BBS message store.
pub(crate) struct SftpSession {
    messages: message::Handle,
    node_id: station::Id,
    /// Authenticated user's callsign.
    operator: Option<station::Callsign>,
    /// Open handles, keyed by handle string.
    handles: HashMap<String, OpenHandle>,
    /// Monotonic handle ID counter.
    next_handle: u64,
}

impl SftpSession {
    /// Create a new SFTP session for the given authenticated user.
    pub(crate) fn new(
        messages: message::Handle,
        node_id: station::Id,
        operator: Option<station::Callsign>,
    ) -> Self {
        Self { messages, node_id, operator, handles: HashMap::new(), next_handle: 0 }
    }

    fn header_at(
        &self,
        path: &ftp::VPath<'_>,
        file: &str,
    ) -> Result<crate::types::message::Header, StatusCode> {
        ftp::header_at(&self.messages, path, file, self.operator.as_ref()).map_err(|e| match e {
            ftp::NotServed::NoSuchFile => StatusCode::NoSuchFile,
            ftp::NotServed::NotYours => StatusCode::PermissionDenied,
            ftp::NotServed::Store(_) => StatusCode::Failure,
        })
    }

    fn alloc_handle(&mut self) -> String {
        let h = self.next_handle;
        self.next_handle += 1;
        format!("h{h}")
    }

    fn dir_attrs() -> FileAttributes {
        FileAttributes {
            size: Some(0),
            uid: Some(0),
            gid: Some(0),
            permissions: Some(0o40755), // S_IFDIR | 0755
            ..FileAttributes::empty()
        }
    }

    fn file_attrs(size: u64, created: jiff::Timestamp) -> FileAttributes {
        let mtime = u32::try_from(created.as_second()).unwrap_or(0);
        FileAttributes {
            size: Some(size),
            uid: Some(0),
            gid: Some(0),
            permissions: Some(0o100444), // S_IFREG | 0444
            mtime: Some(mtime),
            atime: Some(mtime),
            ..FileAttributes::empty()
        }
    }

    fn ok_status(id: u32) -> Status {
        Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        }
    }

    /// Build directory entries for a given virtual path.
    fn build_dir_entries(&self, path: &Path) -> Result<Vec<File>, StatusCode> {
        match ftp::classify_path(path) {
            ftp::VPath::Root => {
                let mut entries = vec![
                    File::new(".", Self::dir_attrs()),
                    File::new("..", Self::dir_attrs()),
                    File::new("bulletins", Self::dir_attrs()),
                ];
                if self.operator.is_some() {
                    entries.push(File::new("personal", Self::dir_attrs()));
                }
                Ok(entries)
            }
            ftp::VPath::Bulletins => {
                let headers = self
                    .messages
                    .list_all(MsgId(0), DIR_LIST_LIMIT)
                    .map_err(|_| StatusCode::Failure)?;
                let cats = ftp::bulletin_categories(&headers);
                let mut entries =
                    vec![File::new(".", Self::dir_attrs()), File::new("..", Self::dir_attrs())];
                for cat in cats {
                    entries.push(File::new(cat, Self::dir_attrs()));
                }
                Ok(entries)
            }
            ftp::VPath::BulletinCategory(cat) => {
                let headers = self
                    .messages
                    .list_bulletins(cat, MsgId(0), DIR_LIST_LIMIT)
                    .map_err(|_| StatusCode::Failure)?;
                let mut entries =
                    vec![File::new(".", Self::dir_attrs()), File::new("..", Self::dir_attrs())];
                for hdr in &headers {
                    entries.push(File::new(
                        ftp::msg_filename(hdr),
                        Self::file_attrs(hdr.body_length as u64, hdr.created),
                    ));
                }
                Ok(entries)
            }
            ftp::VPath::Personal => {
                let Some(operator) = self.operator.as_ref() else {
                    return Err(StatusCode::PermissionDenied);
                };
                let headers = self
                    .messages
                    .list_for_user(operator, MsgId(0), DIR_LIST_LIMIT)
                    .map_err(|_| StatusCode::Failure)?;
                let mut entries =
                    vec![File::new(".", Self::dir_attrs()), File::new("..", Self::dir_attrs())];
                for hdr in &headers {
                    entries.push(File::new(
                        ftp::msg_filename(hdr),
                        Self::file_attrs(hdr.body_length as u64, hdr.created),
                    ));
                }
                Ok(entries)
            }
            _ => Err(StatusCode::NoSuchFile),
        }
    }

    /// Get file attributes for a path.
    fn path_attrs(&self, path: &Path) -> Result<FileAttributes, StatusCode> {
        match ftp::classify_path(path) {
            ftp::VPath::Root
            | ftp::VPath::Bulletins
            | ftp::VPath::BulletinCategory(_)
            | ftp::VPath::Personal => Ok(Self::dir_attrs()),
            ref
            path @ (ftp::VPath::BulletinMessage(_, file) | ftp::VPath::PersonalMessage(file)) => {
                let hdr = self.header_at(path, file)?;
                Ok(Self::file_attrs(hdr.body_length as u64, hdr.created))
            }
            ftp::VPath::NotFound => Err(StatusCode::NoSuchFile),
        }
    }
}

pub(crate) async fn serve(sftp: SftpSession, circuit: crate::protocol::transport::Circuit) {
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    crate::protocol::transport::pump(circuit, ours);
    russh_sftp::server::run(theirs, sftp).await;
}

impl russh_sftp::server::Handler for SftpSession {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(
        &mut self,
        version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        if version < 3 {
            return Err(StatusCode::Failure);
        }
        Ok(Version::new())
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, Self::Error> {
        self.handles.remove(&handle);
        Ok(Self::ok_status(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        let entries = self.build_dir_entries(Path::new(&path))?;
        let handle_str = self.alloc_handle();
        self.handles.insert(handle_str.clone(), OpenHandle::Dir { entries, done: false });
        Ok(Handle { id, handle: handle_str })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, Self::Error> {
        let state = self.handles.get_mut(&handle).ok_or(StatusCode::Failure)?;
        match state {
            OpenHandle::Dir { entries, done } => {
                if *done {
                    Err(StatusCode::Eof)
                } else {
                    *done = true;
                    Ok(Name { id, files: std::mem::take(entries) })
                }
            }
            _ => Err(StatusCode::Failure),
        }
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let normalized = if path.is_empty() || path == "." {
            "/".to_string()
        } else {
            let p = Path::new(&path);
            let mut parts: Vec<&str> = Vec::new();
            for component in p.components() {
                match component {
                    std::path::Component::RootDir => parts.clear(),
                    std::path::Component::Normal(s) => {
                        if let Some(s) = s.to_str() {
                            parts.push(s);
                        }
                    }
                    std::path::Component::ParentDir => {
                        parts.pop();
                    }
                    _ => {}
                }
            }
            if parts.is_empty() { "/".to_string() } else { format!("/{}", parts.join("/")) }
        };
        Ok(Name { id, files: vec![File::dummy(normalized)] })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let attrs = self.path_attrs(Path::new(&path))?;
        Ok(Attrs { id, attrs })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        // No symlinks — same as stat.
        let attrs = self.path_attrs(Path::new(&path))?;
        Ok(Attrs { id, attrs })
    }

    async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, Self::Error> {
        let state = self.handles.get(&handle).ok_or(StatusCode::Failure)?;
        let attrs = match state {
            OpenHandle::Dir { .. } => Self::dir_attrs(),
            OpenHandle::File { data } => {
                let mut a = FileAttributes::empty();
                a.size = Some(data.len() as u64);
                a.permissions = Some(0o100444);
                a
            }
        };
        Ok(Attrs { id, attrs })
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        // Read-only store: reject write flags.
        if pflags.intersects(
            OpenFlags::WRITE | OpenFlags::APPEND | OpenFlags::CREATE | OpenFlags::TRUNCATE,
        ) {
            return Err(StatusCode::PermissionDenied);
        }

        let hdr =
            match ftp::classify_path(Path::new(&filename)) {
                ref path @ (ftp::VPath::BulletinMessage(_, file)
                | ftp::VPath::PersonalMessage(file)) => self.header_at(path, file)?,
                _ => return Err(StatusCode::NoSuchFile),
            };
        let body = self.messages.read_body(hdr.id).map_err(|_| StatusCode::Failure)?;
        let rendered = crate::mail::rfc822::render(&hdr, &body, &self.node_id);

        let handle_str = self.alloc_handle();
        self.handles.insert(handle_str.clone(), OpenHandle::File { data: rendered.into_bytes() });
        Ok(Handle { id, handle: handle_str })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let state = self.handles.get(&handle).ok_or(StatusCode::Failure)?;
        match state {
            OpenHandle::File { data } => {
                let start = usize::try_from(offset).unwrap_or(usize::MAX);
                if start >= data.len() {
                    return Err(StatusCode::Eof);
                }
                let end = (start + len as usize).min(data.len());
                Ok(Data { id, data: data[start..end].to_vec() })
            }
            _ => Err(StatusCode::Failure),
        }
    }

    // Write operations — all denied.

    async fn write(
        &mut self,
        _id: u32,
        _handle: String,
        _offset: u64,
        _data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        Err(StatusCode::PermissionDenied)
    }

    async fn mkdir(
        &mut self,
        _id: u32,
        _path: String,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        Err(StatusCode::PermissionDenied)
    }

    async fn rmdir(&mut self, _id: u32, _path: String) -> Result<Status, Self::Error> {
        Err(StatusCode::PermissionDenied)
    }

    async fn remove(&mut self, _id: u32, _filename: String) -> Result<Status, Self::Error> {
        Err(StatusCode::PermissionDenied)
    }

    async fn rename(
        &mut self,
        _id: u32,
        _oldpath: String,
        _newpath: String,
    ) -> Result<Status, Self::Error> {
        Err(StatusCode::PermissionDenied)
    }

    async fn setstat(
        &mut self,
        _id: u32,
        _path: String,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        Err(StatusCode::PermissionDenied)
    }

    async fn fsetstat(
        &mut self,
        _id: u32,
        _handle: String,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        Err(StatusCode::PermissionDenied)
    }

    async fn symlink(
        &mut self,
        _id: u32,
        _linkpath: String,
        _targetpath: String,
    ) -> Result<Status, Self::Error> {
        Err(StatusCode::PermissionDenied)
    }

    async fn readlink(&mut self, _id: u32, _path: String) -> Result<Name, Self::Error> {
        Err(StatusCode::OpUnsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_attrs_is_directory() {
        let attrs = SftpSession::dir_attrs();
        assert_eq!(attrs.permissions, Some(0o40755));
        assert_eq!(attrs.size, Some(0));
    }

    #[test]
    fn file_attrs_sets_size_and_permissions() {
        let dt = jiff::Timestamp::now();
        let attrs = SftpSession::file_attrs(1024, dt);
        assert_eq!(attrs.size, Some(1024));
        assert_eq!(attrs.permissions, Some(0o100444));
        assert!(attrs.mtime.is_some());
    }
    fn seeded() -> (SftpSession, MsgId, MsgId) {
        use crate::types::message::{Header, Id, Type};
        let store = message::Handle::open(Path::new(":memory:")).unwrap();
        let header = |msg_type, from: &str, to: &str| Header {
            id: Id(0),
            msg_type,
            from: from.into(),
            to: to.into(),
            subject: "x".into(),
            created: jiff::Timestamp::UNIX_EPOCH,
            ..Default::default()
        };
        let theirs =
            store.create_message(header(Type::Personal, "W1AW", "K1ABC"), "their secret").unwrap();
        let bulletin =
            store.create_message(header(Type::Bulletin, "W1AW", "WX"), "weather").unwrap();
        let session = SftpSession::new(
            store,
            station::Id::parse("N7LEM").unwrap(),
            Some(station::Callsign::new("N7LEM").unwrap()),
        );
        (session, theirs, bulletin)
    }

    async fn opened(session: &mut SftpSession, path: &str) -> Result<(), StatusCode> {
        use russh_sftp::server::Handler;
        session.open(1, path.to_owned(), OpenFlags::READ, FileAttributes::empty()).await.map(|_| ())
    }

    async fn stat(session: &mut SftpSession, path: &str) -> Result<(), StatusCode> {
        use russh_sftp::server::Handler;
        session.stat(1, path.to_owned()).await.map(|_| ())
    }

    #[tokio::test]
    async fn someone_elses_personal_message_is_not_served_under_any_path() {
        let (mut session, theirs, _) = seeded();
        for path in [format!("/personal/{theirs}_x.txt"), format!("/bulletins/WX/{theirs}_x.txt")] {
            assert_eq!(
                opened(&mut session, &path).await,
                Err(StatusCode::PermissionDenied),
                "{path}"
            );
            assert_eq!(
                stat(&mut session, &path).await,
                Err(StatusCode::PermissionDenied),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn a_bulletin_is_served_from_its_category_only() {
        let (mut session, _, bulletin) = seeded();
        assert_eq!(opened(&mut session, &format!("/bulletins/WX/{bulletin}_x.txt")).await, Ok(()));
        assert_eq!(
            opened(&mut session, &format!("/bulletins/DX/{bulletin}_x.txt")).await,
            Err(StatusCode::PermissionDenied)
        );
        assert_eq!(
            stat(&mut session, &format!("/personal/{bulletin}_x.txt")).await,
            Err(StatusCode::PermissionDenied)
        );
    }
}
