// SPDX-License-Identifier: MIT

//! Ports a test's processes may bind.

use std::net::{TcpListener, UdpSocket};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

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
/// A port is not reserved, only found free a moment before it is
/// named, so two walks that meet on one at the same instant still
/// collide; what makes that rare is the spread.
pub fn free_ports<const N: usize>() -> [u16; N] {
    const FIRST: u32 = 20_000;
    const AFTER: u32 = 60_000;
    const SLICE: u32 = 32;
    const TRIES: usize = 400;
    static NEXT: OnceLock<AtomicU32> = OnceLock::new();
    let next = NEXT.get_or_init(|| {
        let slices = (AFTER - FIRST) / SLICE;
        AtomicU32::new(std::process::id() % slices * SLICE)
    });
    let mut ports = [0u16; N];
    for port in &mut ports {
        let mut tried = 0;
        *port = loop {
            let candidate =
                u16::try_from(FIRST + next.fetch_add(1, Ordering::Relaxed) % (AFTER - FIRST))
                    .unwrap_or(u16::MAX);
            let tcp = TcpListener::bind(("127.0.0.1", candidate));
            let udp = UdpSocket::bind(("127.0.0.1", candidate));
            if tcp.is_ok() && udp.is_ok() {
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
}
