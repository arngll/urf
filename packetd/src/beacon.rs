// SPDX-License-Identifier: MIT

//! When a port's ARNGLL beacon goes out.
//!
//! A port that beacons sends one every `interval`, from its HAM-64
//! address to all nodes, saying the configured network protocol, that
//! it relays, and the network's name and id when it has them.  A
//! beacon request heard asks for one sooner: at once when the request
//! was to us, and after a short back-off when it was to all nodes, so
//! that the stations answering do not answer together; a request's
//! nonce is echoed in the answer.  The port thread asks `due` on
//! every turn of its loop and sleeps no longer than `until_due`.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md)

use std::sync::Mutex;
use std::time::{Duration, Instant};

use protocol::arngll::beacon::{Beacon, Caps, Nonce, Param};
use protocol::arngll::{FrameInfo, FrameType, NetworkId};
use protocol::hamaddr::HamAddr;

use crate::config::PortArngll;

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
    network_name: Option<String>,
    netid: Option<NetworkId>,
}

/// When beacons go: the next periodic one, if the port beacons at
/// all, and an answer asked for, with the nonce to echo.
#[derive(Debug, Default)]
struct When {
    periodic: Option<Instant>,
    interval: Option<Duration>,
    asked: Option<(Instant, Option<Nonce>)>,
}

impl Beacons {
    /// A port's beacons as its `arngll` block says, counting from `now`.
    pub(crate) fn new(policy: &PortArngll, now: Instant) -> Self {
        Self {
            says: Said {
                protocol: policy.protocol,
                network_name: policy.network_name.clone(),
                netid: policy.netid.map(NetworkId::new),
            },
            when: Mutex::new(When {
                periodic: policy.beacon_interval.map(|interval| now + interval),
                interval: policy.beacon_interval,
                asked: None,
            }),
        }
    }

    /// A beacon request heard at `now`: one is due after `backoff`,
    /// echoing `nonce`.  An answer already due sooner stands.
    pub(crate) fn asked(&self, now: Instant, backoff: Duration, nonce: Option<Nonce>) {
        let mut when = self.lock();
        let due = now + backoff;
        match &when.asked {
            Some((sooner, _)) if *sooner <= due => {}
            _ => when.asked = Some((due, nonce)),
        }
    }

    /// How long the port may sleep before a beacon is due.
    pub(crate) fn until_due(&self, now: Instant) -> Option<Duration> {
        let when = self.lock();
        [when.periodic, when.asked.as_ref().map(|(at, _)| *at)]
            .into_iter()
            .flatten()
            .min()
            .map(|at| at.saturating_duration_since(now))
    }

    /// The beacon due at `now`, if one is, from `src`: its frame and
    /// what it says.
    pub(crate) fn due(&self, now: Instant, src: HamAddr) -> Option<(FrameInfo, Vec<u8>)> {
        let mut when = self.lock();
        let mut nonce = None;
        let mut due = false;
        if let Some((at, _)) = &when.asked
            && *at <= now
        {
            nonce = when.asked.take().and_then(|(_, nonce)| nonce);
            due = true;
        }
        if let (Some(at), Some(interval)) = (when.periodic, when.interval)
            && at <= now
        {
            when.periodic = Some(now + interval);
            due = true;
        }
        if !due {
            return None;
        }
        Some(self.frame(src, nonce))
    }

    /// The beacon from `src`, echoing `nonce`: its frame and what it
    /// says.
    fn frame(&self, src: HamAddr, nonce: Option<Nonce>) -> (FrameInfo, Vec<u8>) {
        let mut params = vec![Param::Caps(Caps {
            relay: true,
            coordinator: false,
        })];
        if let Some(name) = &self.says.network_name {
            params.push(Param::NetworkName(name.clone()));
        }
        let beacon = Beacon {
            protocol: self.says.protocol,
            params,
            nonce,
        };
        let frame = FrameInfo::data(HamAddr::BROADCAST, src, None)
            .as_type(FrameType::Beacon)
            .with_network_id(self.says.netid);
        (frame, beacon.encode())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, When> {
        self.when
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> HamAddr {
        HamAddr::try_from_callsign(s).unwrap()
    }

    fn policy(interval: Option<Duration>) -> PortArngll {
        PortArngll {
            beacon_interval: interval,
            protocol: 90,
            network_name: Some("TEST".into()),
            netid: Some(0x1337),
            ..PortArngll::default()
        }
    }

    fn beacon_of((frame, says): &(FrameInfo, Vec<u8>)) -> (FrameInfo, Beacon) {
        (frame.clone(), Beacon::parse(says).unwrap())
    }

    #[test]
    fn a_port_that_beacons_sends_one_every_interval_from_its_address_to_all_nodes() {
        let start = Instant::now();
        let beacons = Beacons::new(&policy(Some(Duration::from_secs(60))), start);
        assert_eq!(beacons.until_due(start), Some(Duration::from_secs(60)));
        assert!(beacons.due(start, addr("VK3XX")).is_none());
        let at = start + Duration::from_secs(60);
        let bytes = beacons.due(at, addr("VK3XX")).expect("a beacon");
        let (frame, beacon) = beacon_of(&bytes);
        assert_eq!(frame.frame_type(), FrameType::Beacon);
        assert_eq!(frame.dst(), HamAddr::BROADCAST);
        assert_eq!(frame.src(), addr("VK3XX"));
        assert_eq!(frame.network_id(), Some(NetworkId::new(0x1337)));
        assert_eq!(
            beacon,
            Beacon {
                protocol: 90,
                params: vec![
                    Param::Caps(Caps {
                        relay: true,
                        coordinator: false
                    }),
                    Param::NetworkName("TEST".into()),
                ],
                nonce: None,
            }
        );
        // The next is an interval later.
        assert!(beacons.due(at, addr("VK3XX")).is_none());
        assert_eq!(beacons.until_due(at), Some(Duration::from_secs(60)));
    }

    #[test]
    fn a_port_that_does_not_beacon_still_answers_a_request_echoing_its_nonce() {
        let start = Instant::now();
        let beacons = Beacons::new(&policy(None), start);
        assert_eq!(beacons.until_due(start), None);
        let nonce = Nonce::new(&[1, 2, 3, 4]).unwrap();
        beacons.asked(start, Duration::from_millis(40), Some(nonce.clone()));
        assert_eq!(beacons.until_due(start), Some(Duration::from_millis(40)));
        assert!(
            beacons
                .due(start + Duration::from_millis(39), addr("VK3XX"))
                .is_none()
        );
        let bytes = beacons
            .due(start + Duration::from_millis(40), addr("VK3XX"))
            .expect("the answer");
        let (_, beacon) = beacon_of(&bytes);
        assert_eq!(beacon.nonce, Some(nonce));
        assert_eq!(beacons.until_due(start + Duration::from_secs(1)), None);
    }

    #[test]
    fn a_request_asked_sooner_wins_and_the_backoff_is_within_bounds_and_spread() {
        let start = Instant::now();
        let beacons = Beacons::new(&policy(None), start);
        beacons.asked(start, Duration::from_millis(90), None);
        beacons.asked(
            start,
            Duration::from_millis(10),
            Some(Nonce::new(&[9]).unwrap()),
        );
        assert_eq!(beacons.until_due(start), Some(Duration::from_millis(10)));
        beacons.asked(start, Duration::from_millis(50), None);
        assert_eq!(beacons.until_due(start), Some(Duration::from_millis(10)));

        for request in [0u16, 1, 0xBEEF, 0xFFFF] {
            assert!(backoff(request, addr("VK3XX")) <= MAX_BACKOFF);
        }
        assert_ne!(
            backoff(0xBEEF, addr("VK3XX")),
            backoff(0xBEEF, addr("N7LEM"))
        );
        assert_eq!(
            backoff(0xBEEF, addr("VK3XX")),
            backoff(0xBEEF, addr("VK3XX"))
        );
    }
}
