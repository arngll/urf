// SPDX-License-Identifier: MIT

//! Waiting for a process to answer.

use std::net::TcpStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// Wait until something answers on `port`.
pub fn wait_for_port(what: &str, port: u16, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(_) => return,
            Err(e) if Instant::now() >= deadline => {
                panic!("{what} is not listening on port {port} after {timeout:?}: {e}")
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Wait until something answers at the socket `path`.
pub fn wait_for_socket(what: &str, path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(_) => return,
            Err(e) if Instant::now() >= deadline => {
                panic!(
                    "{what} is not listening at {} after {timeout:?}: {e}",
                    path.display()
                )
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Connect to `port`, retrying until the server is up.
pub fn connect(port: u16, timeout: Duration) -> TcpStream {
    let deadline = Instant::now() + timeout;
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => return stream,
            Err(e) if Instant::now() >= deadline => {
                panic!("no listener on port {port} within {timeout:?}: {e}")
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}
