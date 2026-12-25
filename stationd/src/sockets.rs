// SPDX-License-Identifier: ISC

use std::fs::{DirBuilder, File, TryLockError};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use tokio::net::UnixListener;
use tonic::transport::server::Router;

use urf::listen::Bound;

const LOCK: &str = "stationd.lock";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("another stationd is serving the sockets directory {path}", path = path.display())]
    Served { path: PathBuf },
    #[error("cannot make the sockets directory {path}", path = path.display())]
    Make { path: PathBuf, source: std::io::Error },
    #[error("cannot lock the sockets directory {path}", path = path.display())]
    Lock { path: PathBuf, source: std::io::Error },
}

#[derive(Debug)]
pub struct Locked {
    path: PathBuf,
    _lock: File,
}

impl Locked {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let path = made(path).map_err(|source| Error::Make { path: path.to_owned(), source })?;
        let lock = File::options().write(true).create(true).truncate(false).open(path.join(LOCK));
        let locked = lock.map_err(TryLockError::Error).and_then(|lock| {
            lock.try_lock()?;
            Ok(lock)
        });
        match locked {
            Ok(lock) => Ok(Self { path, _lock: lock }),
            Err(TryLockError::WouldBlock) => Err(Error::Served { path }),
            Err(TryLockError::Error(source)) => Err(Error::Lock { path, source }),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn made(path: &Path) -> std::io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    DirBuilder::new().recursive(true).mode(0o700).create(&path)?;
    Ok(path)
}

pub fn serve(path: &Path, router: Router) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let path = path.to_owned();
    let listener = Bound::Unix(UnixListener::bind(&path)?, path.clone());
    tokio::spawn(async move {
        if let Err(e) = router.serve_with_incoming(listener.incoming()).await {
            log::error!("serving {}: {e}", path.display());
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests;
