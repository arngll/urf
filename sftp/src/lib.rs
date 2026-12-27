// SPDX-License-Identifier: ISC

//! SFTP subsystem handler for the SSH server.
//!
//! Presents the BBS message store as a virtual filesystem,
//! reusing the same directory layout as the FTP server:
//!
//! ```text
//! /                           root
//! /<CATEGORY>/                bulletins in category
//! /<CATEGORY>/<id>_<subject>.txt
//! /<CALLSIGN>/                personal messages for logged-in user
//! /<CALLSIGN>/<id>_<subject>.txt
//! /<CALLSIGN>/SENT/           messages the logged-in user sent
//! /<CALLSIGN>/SENT/<id>_<subject>.txt
//! ```

use std::collections::HashMap;
use std::path::Path;

use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, Status, StatusCode,
    Version,
};

use tokio::io::{AsyncRead, AsyncWrite};

use messagesd_client::message::{self, Requester};
use urf::station;

use internet_utils::files;

/// State for an open SFTP handle.
enum OpenHandle {
    /// An open directory with cached file entries.
    Dir { entries: Vec<File>, done: bool },
    /// An open file with rendered content.
    File { data: Vec<u8> },
}

/// SFTP session handler backed by the BBS message store.
pub struct SftpSession {
    messages: message::Handle,
    node_id: station::Id,
    /// Authenticated user.
    requester: Requester,
    /// Open handles, keyed by handle string.
    handles: HashMap<SftpHandle, OpenHandle>,
    /// Monotonic handle ID counter.
    next_handle: u64,
}

fn refused(e: &files::NotServed) -> StatusCode {
    match e {
        files::NotServed::NoSuchFile | files::NotServed::NotADirectory => StatusCode::NoSuchFile,
        files::NotServed::NotYours => StatusCode::PermissionDenied,
        files::NotServed::Store(_) => StatusCode::Failure,
    }
}

fn unchanged(e: &files::NotChanged) -> StatusCode {
    match e {
        files::NotChanged::NoSuchDirectory | files::NotChanged::NoSuchFile => {
            StatusCode::NoSuchFile
        }
        files::NotChanged::NameNotAllowed | files::NotChanged::NotYours => {
            StatusCode::PermissionDenied
        }
        files::NotChanged::AlreadyThere
        | files::NotChanged::NotEmpty
        | files::NotChanged::Store(_) => StatusCode::Failure,
    }
}

impl SftpSession {
    /// Create a new SFTP session for the given authenticated user.
    pub fn new(
        messages: message::Handle,
        node_id: station::Id,
        operator: station::Callsign,
    ) -> Self {
        Self {
            messages,
            node_id,
            requester: Requester::User(operator),
            handles: HashMap::new(),
            next_handle: 0,
        }
    }

    fn alloc_handle(&mut self) -> SftpHandle {
        let h = self.next_handle;
        self.next_handle += 1;
        format!("h{h}").into()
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

    fn attrs(kind: files::Kind) -> FileAttributes {
        match kind {
            files::Kind::Dir => Self::dir_attrs(),
            files::Kind::File { size, created } => Self::file_attrs(size, created),
        }
    }

    async fn build_dir_entries(&self, path: &Path) -> Result<Vec<File>, StatusCode> {
        let listed = files::list(&self.messages, path, self.requester, &self.node_id)
            .await
            .map_err(|e| refused(&e))?;
        let here = [File::new(".", Self::dir_attrs()), File::new("..", Self::dir_attrs())];
        Ok(here
            .into_iter()
            .chain(listed.into_iter().map(|entry| File::new(entry.name, Self::attrs(entry.kind))))
            .collect())
    }

    async fn path_attrs(&self, path: &Path) -> Result<FileAttributes, StatusCode> {
        files::stat(&self.messages, path, self.requester, &self.node_id)
            .await
            .map(Self::attrs)
            .map_err(|e| refused(&e))
    }
}

pub async fn serve<S>(sftp: SftpSession, mut channel: S) -> std::io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut ours, theirs) = tokio::io::duplex(64 * 1024);
    russh_sftp::server::run(theirs, sftp).await;
    tokio::io::copy_bidirectional(&mut channel, &mut ours).await.map(drop)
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

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.handles.remove(&handle);
        Ok(Self::ok_status(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        let entries = self.build_dir_entries(Path::new(&path)).await?;
        let handle = self.alloc_handle();
        self.handles.insert(handle.clone(), OpenHandle::Dir { entries, done: false });
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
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
        let attrs = self.path_attrs(Path::new(&path)).await?;
        Ok(Attrs { id, attrs })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        // There are no symlinks, so this is the same as `stat`.
        let attrs = self.path_attrs(Path::new(&path)).await?;
        Ok(Attrs { id, attrs })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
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
        // Read-only files: reject write flags.
        if pflags.intersects(
            OpenFlags::WRITE | OpenFlags::APPEND | OpenFlags::CREATE | OpenFlags::TRUNCATE,
        ) {
            return Err(StatusCode::PermissionDenied);
        }

        let data =
            files::contents(&self.messages, Path::new(&filename), self.requester, &self.node_id)
                .await
                .map_err(|e| refused(&e))?;

        let handle = self.alloc_handle();
        self.handles.insert(handle.clone(), OpenHandle::File { data });
        Ok(Handle { id, handle })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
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

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        files::make_directory(&self.messages, Path::new(&path), self.requester)
            .await
            .map_err(|e| unchanged(&e))?;
        Ok(Self::ok_status(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        files::remove_directory(&self.messages, Path::new(&path), self.requester)
            .await
            .map_err(|e| unchanged(&e))?;
        Ok(Self::ok_status(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, Self::Error> {
        let (src, dst) = (Path::new(&oldpath), Path::new(&newpath));
        files::move_file(&self.messages, src, dst, self.requester)
            .await
            .map_err(|e| unchanged(&e))?;
        Ok(Self::ok_status(id))
    }

    // Write operations — all denied.

    async fn write(
        &mut self,
        _id: u32,
        _handle: SftpHandle,
        _offset: u64,
        _data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        Err(StatusCode::PermissionDenied)
    }

    async fn remove(&mut self, _id: u32, _filename: String) -> Result<Status, Self::Error> {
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
        _handle: SftpHandle,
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
        let attrs = SftpSession::file_attrs(1024, jiff::Timestamp::constant(1_700_000_000, 0));
        assert_eq!(attrs.size, Some(1024));
        assert_eq!((attrs.uid, attrs.gid), (Some(0), Some(0)));
        assert_eq!((attrs.user, attrs.group), (None, None));
        assert_eq!(attrs.permissions, Some(0o100444));
        assert_eq!((attrs.mtime, attrs.atime), (Some(1_700_000_000), Some(1_700_000_000)));
    }

    async fn seeded() -> SftpSession {
        SftpSession::new(
            testkit::files::filed().client.messages,
            "N7LEM".parse::<station::Id>().unwrap(),
            "N7LEM".parse::<station::Callsign>().unwrap(),
        )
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
        let mut session = seeded().await;
        for (path, refusal) in [
            ("/N7LEM/1_x.txt", StatusCode::NoSuchFile),
            ("/W1AW/SENT/1_x.txt", StatusCode::NoSuchFile),
            ("/K1ABC/1_x.txt", StatusCode::PermissionDenied),
        ] {
            assert_eq!(opened(&mut session, path).await, Err(refusal), "{path}");
            assert_eq!(stat(&mut session, path).await, Err(refusal), "{path}");
        }
    }

    #[tokio::test]
    async fn a_user_makes_and_removes_directories_and_moves_messages_and_deletes_none() {
        use russh_sftp::server::Handler;
        let node_id = "N7LEM".parse::<station::Id>().unwrap();
        let sender = "W1AW".parse::<station::Callsign>().unwrap();
        let mut session =
            SftpSession::new(testkit::files::filed().client.messages, node_id, sender);
        for (path, answered) in [
            ("/W1AW/Saved", Ok(StatusCode::Ok)),
            ("/W1AW/Saved", Err(StatusCode::Failure)),
            ("/W1AW/2026", Err(StatusCode::PermissionDenied)),
            ("/N7LEM/Saved", Err(StatusCode::PermissionDenied)),
        ] {
            let made = session.mkdir(1, path.to_owned(), FileAttributes::empty()).await;
            assert_eq!(made.map(|status| status.status_code), answered, "{path}");
        }
        for (src, dst, answered) in [
            ("/W1AW/SENT/1_x.txt", "/W1AW/Saved/1_x.txt", Ok(StatusCode::Ok)),
            ("/W1AW/SENT/1_x.txt", "/W1AW/Saved/1_x.txt", Err(StatusCode::NoSuchFile)),
            ("/W1AW/SENT/2_x.txt", "/W1AW/Trash/2_x.txt", Err(StatusCode::NoSuchFile)),
        ] {
            let moved = session.rename(1, src.to_owned(), dst.to_owned()).await;
            assert_eq!(moved.map(|status| status.status_code), answered, "{src} to {dst}");
        }
        let removed = session.rmdir(1, "/W1AW/Saved".to_owned()).await;
        assert_eq!(removed.map(|status| status.status_code), Err(StatusCode::Failure));
        let deleted = session.remove(1, "/W1AW/Saved/1_x.txt".to_owned()).await;
        assert_eq!(deleted.map(|status| status.status_code), Err(StatusCode::PermissionDenied));
        let back = session.rename(1, "/W1AW/Saved/1_x.txt".into(), "/W1AW/SENT/1_x.txt".into());
        assert_eq!(back.await.map(|status| status.status_code), Ok(StatusCode::Ok));
        let removed = session.rmdir(1, "/W1AW/Saved".to_owned()).await;
        assert_eq!(removed.map(|status| status.status_code), Ok(StatusCode::Ok));
    }

    #[tokio::test]
    async fn the_sent_directory_has_what_the_user_sent() {
        let messages = testkit::files::filed().client.messages;
        let node_id = "N7LEM".parse::<station::Id>().unwrap();
        let mut sender = SftpSession::new(
            messages.clone(),
            node_id,
            "W1AW".parse::<station::Callsign>().unwrap(),
        );
        let names = async |session: &SftpSession, path: &str| -> Vec<String> {
            let entries = session.build_dir_entries(Path::new(path)).await.unwrap();
            entries.into_iter().map(|entry| entry.filename).collect()
        };
        assert_eq!(names(&sender, "/").await, [".", "..", "W1AW", "WX"]);
        assert_eq!(names(&sender, "/W1AW").await, [".", "..", "SENT"]);
        assert_eq!(names(&sender, "/W1AW/SENT").await, [".", "..", "1_x.txt", "2_x.txt"]);
        assert_eq!(opened(&mut sender, "/W1AW/SENT/1_x.txt").await, Ok(()));
        let mut other =
            SftpSession::new(messages, node_id, "N7LEM".parse::<station::Callsign>().unwrap());
        assert_eq!(names(&other, "/N7LEM/SENT").await, [".", ".."]);
        assert_eq!(opened(&mut other, "/N7LEM/SENT/1_x.txt").await, Err(StatusCode::NoSuchFile));
    }

    #[tokio::test]
    async fn stat_and_fstat_and_a_listing_give_the_length_of_what_is_read() {
        use russh_sftp::server::Handler;
        let mut session = SftpSession::new(
            testkit::files::filed_with_an_attachment().client.messages,
            "N7LEM".parse::<station::Id>().unwrap(),
            "N7LEM".parse::<station::Callsign>().unwrap(),
        );
        for (path, size) in [("/WX/1_x.txt", 118), ("/WX/2_x.txt", 480)] {
            let stat = session.stat(1, path.to_owned()).await.unwrap();
            assert_eq!(stat.attrs.size, Some(size), "{path}");
            let opened = session.open(1, path.into(), OpenFlags::READ, FileAttributes::empty());
            let handle = opened.await.unwrap().handle;
            let fstat = session.fstat(1, handle.clone()).await.unwrap();
            assert_eq!(fstat.attrs.size, Some(size), "{path}");
            let read = session.read(1, handle, 0, 4096).await.unwrap();
            assert_eq!(read.data.len() as u64, size, "{path}");
        }
        let entries = session.build_dir_entries(Path::new("/WX")).await.unwrap();
        let sizes: Vec<Option<u64>> = entries.iter().map(|entry| entry.attrs.size).collect();
        assert_eq!(sizes, [Some(0), Some(0), Some(118), Some(480)]);
    }

    #[tokio::test]
    async fn a_bulletin_is_served_from_its_category_only() {
        let mut session = seeded().await;
        assert_eq!(opened(&mut session, "/WX/1_x.txt").await, Ok(()));
        for path in ["/DX/1_x.txt", "/N7LEM/1_x.txt"] {
            assert_eq!(stat(&mut session, path).await, Err(StatusCode::NoSuchFile), "{path}");
        }
    }
}
