// SPDX-License-Identifier: ISC

//! When a port's ARNGLL beacon goes out.
//!
//! A port that beacons sends one every `interval`, from its HAM-64
//! address to all nodes, saying the configured network protocol, that
//! it relays, and the network's name when it has one.  A
//! beacon request heard asks for one sooner: at once, to the station
//! that asked, when the request was to us, and to all nodes after a
//! short back-off when it was to all nodes, so that the stations
//! answering do not answer together; a request's nonce is echoed in
//! the answer.  The port thread asks `due` on every turn of its loop
//! and sleeps no longer than `until_due`.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::collections::HashMap;
use std::time::{Duration, Instant};

use protocol::arngll::beacon::{Beacon, Caps, NetworkName, Nonce, Param};
use protocol::arngll::{Direction, FrameInfo, FrameType};
use urf::arngll::HamAddr;

use crate::config::PortArngll;
use crate::sync::{Mutex, MutexGuard};

/// The most a station waits before answering a request to all nodes:
/// the specification's MAX_MCAST_RESPONSE_BACKOFF.
pub(crate) const MAX_BACKOFF: Duration = Duration::from_millis(100);

/// What a port says in its beacons, and when the next is due.
pub(crate) struct Beacons {
    says: Said,
    when: Mutex<When>,
}

/// The beacon's content, fixed by the port's configuration.
struct Said {
    protocol: u32,
    network_name: Option<NetworkName>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Ends {
    pub(crate) src: HamAddr,
    pub(crate) dst: HamAddr,
    pub(crate) relay: Option<HamAddr>,
}

/// When beacons go: the next periodic one, if the port beacons at
/// all, and the answers asked for, by the address asked and where each
/// goes, with the nonce to echo.
#[derive(Debug, Default)]
struct When {
    periodic: Option<Instant>,
    interval: Option<Duration>,
    asked: HashMap<Ends, Answer>,
}

#[derive(Debug)]
struct Answer {
    at: Instant,
    nonce: Option<Nonce>,
}

impl Beacons {
    /// A port's beacons as its `arngll` block says, counting from `now`.
    pub(crate) fn new(policy: &PortArngll, now: Instant) -> Self {
        Self {
            says: Said { protocol: policy.protocol, network_name: policy.network_name.clone() },
            when: Mutex::new(When {
                periodic: policy.beacon_interval.map(|interval| now + interval),
                interval: policy.beacon_interval,
                asked: HashMap::new(),
            }),
        }
    }

    /// A beacon request heard at `now`: one is due between `ends`
    /// after `backoff`, echoing `nonce`.  An answer between the two
    /// already due sooner stands.
    pub(crate) fn asked(&self, now: Instant, backoff: Duration, ends: Ends, nonce: Option<Nonce>) {
        let mut when = self.lock();
        let at = now + backoff;
        if when.asked.get(&ends).is_none_or(|answer| at < answer.at) {
            when.asked.insert(ends, Answer { at, nonce });
        }
    }

    /// How long the port may sleep before a beacon is due.
    pub(crate) fn until_due(&self, now: Instant) -> Option<Duration> {
        let when = self.lock();
        when.asked
            .values()
            .map(|answer| answer.at)
            .chain(when.periodic)
            .min()
            .map(|at| at.saturating_duration_since(now))
    }

    /// The beacon due at `now`, if one is, a periodic one from `us`: its
    /// frame and what it says.
    pub(crate) fn due(&self, now: Instant, us: Option<HamAddr>) -> Option<(FrameInfo, Vec<u8>)> {
        let mut when = self.lock();
        let asked = when.asked.iter().filter(|(_, answer)| answer.at <= now);
        let answering = asked.min_by_key(|(_, answer)| answer.at).map(|(ends, _)| *ends);
        let nonce = answering.and_then(|ends| when.asked.remove(&ends)?.nonce);
        let to_all = us.map(|src| Ends { src, dst: HamAddr::BROADCAST, relay: None });
        let ends = answering.or(to_all)?;
        let mut due = answering.is_some();
        if ends.dst == HamAddr::BROADCAST
            && let (Some(at), Some(interval)) = (when.periodic, when.interval)
            && at <= now
        {
            when.periodic = Some(now + interval);
            due = true;
        }
        due.then(|| self.frame(ends, nonce))
    }

    /// The beacon between `ends`, echoing `nonce`: its frame and
    /// what it says.
    fn frame(&self, ends: Ends, nonce: Option<Nonce>) -> (FrameInfo, Vec<u8>) {
        let mut params = vec![Param::Caps(Caps::RELAY)];
        if let Some(name) = &self.says.network_name {
            params.push(Param::NetworkName(name.clone()));
        }
        let beacon = Beacon { protocol: self.says.protocol, params, nonce };
        let relay = ends.relay.map(|relay| (relay, Direction::Inbound));
        let frame = FrameInfo::data(ends.dst, ends.src, relay).as_type(FrameType::Beacon);
        (frame, beacon.encode())
    }

    fn lock(&self) -> MutexGuard<'_, When> {
        self.when.lock()
    }
}

/// How long a station waits before answering a request to all nodes:
/// within MAX_BACKOFF, by the request's checksum and its own address,
/// so that two stations hearing one request answer apart, and the
/// same station answers the same request at the same time.
pub(crate) fn backoff(request: u16, ours: HamAddr) -> Duration {
    let spread = u32::from(request ^ ours.chunks()[0])
        % (u32::try_from(MAX_BACKOFF.as_millis()).unwrap_or(u32::MAX) + 1);
    Duration::from_millis(u64::from(spread))
}

#[cfg(all(test, packetd_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
