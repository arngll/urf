// SPDX-License-Identifier: ISC

//! Ports that a test's processes may bind.
//!
//! We find a free port by binding it, and then reserve it against other
//! test runs on this machine by locking a file named for the port under
//! the temp directory.  The lock is kept until this process exits.  Only
//! testkit uses these locks, so a port that any other program is going to
//! use is skipped only if that program has already bound it.

use std::fs::File;
use std::net::{TcpListener, UdpSocket};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use rustix::fs::FlockOperation;

const FIRST: u32 = 20_000;
const AFTER: u32 = 32_768;
const SLICE: u32 = 32;
const TRIES: usize = 400;

/// A port reserved by a lock on its file for as long as this value lives.
struct Held {
    lock: File,
}

impl Drop for Held {
    fn drop(&mut self) {
        rustix::fs::flock(&self.lock, FlockOperation::Unlock).ok();
    }
}

/// Reserve `port` against the other runs on this machine, or return
/// `None` if one of them already holds it.
fn hold(port: u16) -> Option<Held> {
    let dir = std::env::temp_dir().join("packetd-testkit-ports");
    std::fs::create_dir_all(&dir)
        .unwrap_or_else(|e| panic!("cannot create {}: {e}", dir.display()));
    let path = dir.join(port.to_string());
    let file =
        File::create(&path).unwrap_or_else(|e| panic!("cannot create {}: {e}", path.display()));
    rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive).ok()?;
    Some(Held { lock: file })
}

/// `N` distinct ports that the test's processes may bind.
///
/// We do not ask the kernel for a port with `127.0.0.1:0`.  Such a port
/// is free again as soon as this function returns, and another test
/// asking at the same moment is easily given the same one, so whichever
/// process binds second fails with an address in use.
///
/// Under nextest each test is its own process, so the search starts at a
/// slice of the range chosen by this process's id.  A slice is wider than
/// any test needs, because two tests running at once have neighboring ids
/// and would otherwise search overlapping ports.  A port that is already
/// bound on either TCP or UDP is skipped, because the caller may want
/// either.
///
/// The slices are not enough to separate two runs that share the machine,
/// so each port returned is also locked until this process exits (see the
/// module's documentation), and a port locked by another run is skipped.
pub fn free_ports<const N: usize>() -> [u16; N] {
    static NEXT: OnceLock<AtomicU32> = OnceLock::new();
    let next = NEXT.get_or_init(|| {
        let slices = (AFTER - FIRST) / SLICE;
        AtomicU32::new(std::process::id() % slices * SLICE)
    });
    free_ports_walking(next)
}

/// The search made by `free_ports`, starting from `next`.
fn free_ports_walking<const N: usize>(next: &AtomicU32) -> [u16; N] {
    static HELD: Mutex<Vec<Held>> = Mutex::new(Vec::new());
    let mut ports = [0u16; N];
    for port in &mut ports {
        let mut tried = 0;
        *port = loop {
            let candidate =
                u16::try_from(FIRST + next.fetch_add(1, Ordering::Relaxed) % (AFTER - FIRST))
                    .unwrap_or(u16::MAX);
            if let Some(held) = hold(candidate)
                && TcpListener::bind(("127.0.0.1", candidate)).is_ok()
                && UdpSocket::bind(("127.0.0.1", candidate)).is_ok()
            {
                HELD.lock().unwrap_or_else(|e| e.into_inner()).push(held);
                break candidate;
            }
            tried += 1;
            assert!(tried < TRIES, "no free port in {TRIES} tries from {FIRST}");
        };
    }
    ports
}

#[cfg(test)]
mod tests;
