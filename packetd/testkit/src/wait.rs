// SPDX-License-Identifier: MIT

//! Waiting for a process to answer.

use std::net::TcpStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// Try `attempt` every 50ms until it succeeds or `timeout` passes;
/// then the test fails with what `refused` makes of the last error.
pub fn until<T>(
    timeout: Duration,
    refused: impl Fn(std::io::Error) -> String,
    mut attempt: impl FnMut() -> std::io::Result<T>,
) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        match attempt() {
            Ok(value) => return value,
            Err(e) if Instant::now() >= deadline => panic!("{}", refused(e)),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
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
