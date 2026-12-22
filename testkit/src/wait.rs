// SPDX-License-Identifier: ISC

//! Waiting for a process to answer.

use std::net::TcpStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long [`tried`] waits between attempts.
const RETRY: Duration = Duration::from_millis(50);

/// Try `attempt` every 50ms until it succeeds or `timeout` passes, and
/// return the result of the last attempt.
pub fn tried<T, E>(timeout: Duration, mut attempt: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    let deadline = Instant::now() + timeout;
    loop {
        match attempt() {
            Err(e) if Instant::now() < deadline => {
                drop(e);
                std::thread::sleep(RETRY);
            }
            last => return last,
        }
    }
}

/// Like [`tried`], but for an asynchronous `attempt`.
pub async fn tried_async<T, E>(
    timeout: Duration,
    mut attempt: impl AsyncFnMut() -> Result<T, E>,
) -> Result<T, E> {
    let deadline = Instant::now() + timeout;
    loop {
        match attempt().await {
            Err(e) if Instant::now() < deadline => {
                drop(e);
                tokio::time::sleep(RETRY).await;
            }
            last => return last,
        }
    }
}

/// Try `attempt` every 50ms until it succeeds.  If `timeout` passes
/// first, panic with the message that `refused` makes from the last
/// error.
pub fn until<T, E>(
    timeout: Duration,
    refused: impl Fn(E) -> String,
    attempt: impl FnMut() -> Result<T, E>,
) -> T {
    tried(timeout, attempt).unwrap_or_else(|e| panic!("{}", refused(e)))
}

/// Like [`until`], but for an asynchronous `attempt`.
pub async fn until_async<T, E>(
    timeout: Duration,
    refused: impl Fn(E) -> String,
    attempt: impl AsyncFnMut() -> Result<T, E>,
) -> T {
    tried_async(timeout, attempt).await.unwrap_or_else(|e| panic!("{}", refused(e)))
}

/// Call `next` every 5ms until it returns a value or `timeout` passes.
pub fn polled<T>(timeout: Duration, mut next: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = next() {
            return Some(value);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Wait until a connection to `port` succeeds.
pub fn wait_for_port(what: &str, port: u16, timeout: Duration) {
    until(
        timeout,
        |e| format!("{what} is not listening on port {port} after {timeout:?}: {e}"),
        || TcpStream::connect(("127.0.0.1", port)).map(drop),
    );
}

/// Wait until a connection to the socket at `path` succeeds.
pub fn wait_for_socket(what: &str, path: &Path, timeout: Duration) {
    until(
        timeout,
        |e| format!("{what} is not listening at {} after {timeout:?}: {e}", path.display()),
        || std::os::unix::net::UnixStream::connect(path).map(drop),
    );
}

/// Connect to `port`, retrying until the server is up.
pub fn connect(port: u16, timeout: Duration) -> TcpStream {
    until(
        timeout,
        |e| format!("no listener on port {port} within {timeout:?}: {e}"),
        || TcpStream::connect(("127.0.0.1", port)),
    )
}

#[cfg(test)]
mod tests;
