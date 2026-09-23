// SPDX-License-Identifier: MIT

//! Waiting for a process to answer.

use std::net::TcpStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long [`tried`] waits between attempts.
const RETRY: Duration = Duration::from_millis(50);

/// Try `attempt` every 50ms until it succeeds or `timeout` passes:
/// what it gave last, either way.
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

/// [`tried`] for an `attempt` that awaits.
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

/// Try `attempt` every 50ms until it succeeds or `timeout` passes;
/// then the test fails with what `refused` makes of the last error.
pub fn until<T, E>(
    timeout: Duration,
    refused: impl Fn(E) -> String,
    attempt: impl FnMut() -> Result<T, E>,
) -> T {
    tried(timeout, attempt).unwrap_or_else(|e| panic!("{}", refused(e)))
}

/// [`until`] for an `attempt` that awaits.
pub async fn until_async<T, E>(
    timeout: Duration,
    refused: impl Fn(E) -> String,
    attempt: impl AsyncFnMut() -> Result<T, E>,
) -> T {
    tried_async(timeout, attempt)
        .await
        .unwrap_or_else(|e| panic!("{}", refused(e)))
}

/// Ask `next` every 5ms until it gives something or `timeout` passes.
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

/// Wait until something answers on `port`.
pub fn wait_for_port(what: &str, port: u16, timeout: Duration) {
    until(
        timeout,
        |e| format!("{what} is not listening on port {port} after {timeout:?}: {e}"),
        || TcpStream::connect(("127.0.0.1", port)).map(drop),
    );
}

/// Wait until something answers at the socket `path`.
pub fn wait_for_socket(what: &str, path: &Path, timeout: Duration) {
    until(
        timeout,
        |e| {
            format!(
                "{what} is not listening at {} after {timeout:?}: {e}",
                path.display()
            )
        },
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
mod tests {
    use super::*;

    #[test]
    fn until_returns_what_the_attempt_gives_once_it_gives_it() {
        let mut attempts = 0;
        let got = until(
            Duration::from_secs(1),
            |_| "not yet".to_owned(),
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(std::io::Error::other("refused"))
                } else {
                    Ok(attempts)
                }
            },
        );
        assert_eq!(got, 3);
    }

    #[test]
    #[should_panic(expected = "the thing is not up after 60ms: refused")]
    fn until_gives_up_with_the_refusal_named() {
        until(
            Duration::from_millis(60),
            |e| format!("the thing is not up after 60ms: {e}"),
            || Err::<(), _>(std::io::Error::other("refused")),
        );
    }
    #[test]
    fn tried_gives_the_first_success_or_the_last_refusal() {
        let mut asked = 0;
        let got = tried(Duration::from_secs(1), || {
            asked += 1;
            if asked == 3 { Ok(asked) } else { Err(asked) }
        });
        assert_eq!(got, Ok(3));
        let mut asked = 0;
        let got = tried(Duration::from_millis(120), || {
            asked += 1;
            Err::<(), _>(asked)
        });
        assert_eq!(got, Err(asked));
        assert!(asked >= 2, "asked {asked} times in 120ms");
    }

    #[tokio::test]
    async fn tried_async_gives_the_first_success_or_the_last_refusal() {
        let mut asked = 0;
        let got = tried_async(Duration::from_secs(1), async || {
            asked += 1;
            if asked == 3 { Ok(asked) } else { Err(asked) }
        })
        .await;
        assert_eq!(got, Ok(3));
        let got = tried_async(Duration::from_millis(120), async || {
            Err::<(), _>("still no")
        })
        .await;
        assert_eq!(got, Err("still no"));
    }

    #[test]
    fn polled_gives_what_arrives_within_the_time_and_nothing_after_it() {
        let mut asked = 0;
        let got = polled(Duration::from_secs(1), || {
            asked += 1;
            (asked == 4).then_some("here")
        });
        assert_eq!(got, Some("here"));
        assert_eq!(polled(Duration::from_millis(20), || None::<()>), None);
    }
}
