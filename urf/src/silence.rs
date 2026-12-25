// SPDX-License-Identifier: ISC

use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{sender} has sent nothing for {}", crate::duration::friendly(*.limit))]
pub struct Silent {
    sender: &'static str,
    limit: Duration,
}

impl From<Silent> for std::io::Error {
    fn from(silent: Silent) -> Self {
        Self::new(std::io::ErrorKind::TimedOut, silent)
    }
}

pub async fn unless_silent<T>(
    sender: &'static str,
    limit: Duration,
    heard: impl Future<Output = T>,
) -> Result<T, Silent> {
    tokio::time::timeout(limit, heard).await.map_err(|_| Silent { sender, limit })
}
