// SPDX-License-Identifier: MIT

//! Ports a test's processes may bind.
//!
//! A port is found free by binding it, and then held against the
//! other test runs on this machine by a lock on a file named for it
//! under the temp directory, kept until this process exits.  The
//! lock is testkit's convention: a run that binds ports without
//! asking here, or any other program, is still only stepped over
//! when it has already bound the port.

use std::fs::File;
use std::net::{TcpListener, UdpSocket};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use rustix::fs::FlockOperation;

const FIRST: u32 = 20_000;
const AFTER: u32 = 60_000;
const SLICE: u32 = 32;
const TRIES: usize = 400;

/// A port held for as long as this value lives: the lock on its file.
struct Held {
    _lock: File,
}

/// Hold `port` against the other runs on this machine, or `None` when
/// one of them already holds it.
fn hold(port: u16) -> Option<Held> {
    let dir = std::env::temp_dir().join("ukza-testkit-ports");
    std::fs::create_dir_all(&dir)
        .unwrap_or_else(|e| panic!("cannot create {}: {e}", dir.display()));
    let path = dir.join(port.to_string());
    let file =
        File::create(&path).unwrap_or_else(|e| panic!("cannot create {}: {e}", path.display()));
    rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive).ok()?;
    Some(Held { _lock: file })
}

/// `N` distinct ports the test's processes may bind.
///
/// Not from the ephemeral range.  A port the kernel gives for
/// `127.0.0.1:0` is free again as soon as this returns, and another
/// test asking at the same moment is readily given the same one,
/// which is an address in use at whichever process binds second --
/// the flake that failed two ether tests in one run and passed on
/// its own.  Each test is its own process under nextest, so the walk
/// starts at the slice this process's id names, a slice wider than
/// any test asks for, since two tests running at once have
/// neighboring ids and neighboring walks would collide as readily
/// as the ephemeral range does.  A port something else holds is
/// stepped over, on UDP as well as TCP, a caller wanting either.
///
/// The spread is not enough when two runs share the machine, so a
/// port named here is also held (see the module) until this process
/// exits, and a port another run holds is stepped over like one
/// something has bound.
pub fn free_ports<const N: usize>() -> [u16; N] {
    static NEXT: OnceLock<AtomicU32> = OnceLock::new();
    let next = NEXT.get_or_init(|| {
        let slices = (AFTER - FIRST) / SLICE;
        AtomicU32::new(std::process::id() % slices * SLICE)
    });
    free_ports_walking(next)
}

/// The walk `free_ports` makes, from wherever `next` points.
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
mod tests {
    use super::*;

    #[test]
    fn the_ports_are_distinct_and_outside_the_ephemeral_range() {
        let ports = free_ports::<4>();
        let mut seen = ports.to_vec();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 4, "{ports:?}");
        assert!(
            ports.iter().all(|p| (20_000..60_000).contains(p)),
            "{ports:?}"
        );
    }

    fn start() -> u32 {
        std::process::id() % ((AFTER - FIRST) / SLICE) * SLICE
    }

    #[test]
    fn a_port_this_process_holds_cannot_be_held_again_until_it_is_let_go() {
        let port = u16::try_from(FIRST + start() + 20).unwrap();
        let first = hold(port);
        assert!(first.is_some());
        assert!(hold(port).is_none());
        drop(first);
        assert!(hold(port).is_some());
    }

    #[test]
    fn the_walk_steps_over_a_port_another_walk_holds() {
        let from = start() + 24;
        let taken = u16::try_from(FIRST + from).unwrap();
        let _held = hold(taken).unwrap();
        let next = AtomicU32::new(from);
        let ports = free_ports_walking::<1>(&next);
        assert_eq!(ports, [taken + 1]);
        assert!(hold(taken + 1).is_none(), "the walk holds what it named");
    }
}
