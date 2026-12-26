// SPDX-License-Identifier: ISC

use std::fs::{File, Permissions};
use std::io::{self, ErrorKind, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use tempfile::NamedTempFile;

const NEW_FILE_MODE: u32 = 0o666;

pub(crate) async fn replace(path: &Path, text: &str) -> io::Result<()> {
    let path = path.to_owned();
    let text = text.to_owned();
    tokio::task::spawn_blocking(move || replace_blocking(&path, &text))
        .await
        .map_err(io::Error::other)?
}

fn replace_blocking(path: &Path, text: &str) -> io::Result<()> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let mut new = match path.metadata() {
        Ok(old) => {
            let new = NamedTempFile::new_in(dir)?;
            new.as_file().set_permissions(old.permissions())?;
            new
        }
        Err(e) if e.kind() == ErrorKind::NotFound => tempfile::Builder::new()
            .permissions(Permissions::from_mode(NEW_FILE_MODE))
            .tempfile_in(dir)?,
        Err(e) => return Err(e),
    };
    new.write_all(text.as_bytes())?;
    new.as_file().sync_all()?;
    let dir = File::open(dir)?;
    new.persist(path).map_err(|e| e.error)?;
    dir.sync_all()
}
