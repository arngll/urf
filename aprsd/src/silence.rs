// SPDX-License-Identifier: ISC

use std::time::Duration;

pub(crate) async fn unless_silent<T>(
    sender: &str,
    limit: Duration,
    heard: impl Future<Output = T>,
) -> std::io::Result<T> {
    tokio::time::timeout(limit, heard).await.map_err(|_| {
        let why = format!("{sender} has sent nothing for {}", urf::duration::friendly(limit));
        std::io::Error::new(std::io::ErrorKind::TimedOut, why)
    })
}
