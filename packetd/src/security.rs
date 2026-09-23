// SPDX-License-Identifier: MIT

//! A port's ARNGLL security: the keys it shares, its own frame counter
//! reserved ahead in a file, and the counters its peers have used
//! (ukza-3fe.4).
//!
//! Every frame the port sends is sealed, authentication only, with the
//! key it shares with the station the frame goes to on this hop, or
//! else with the index key it names for the rest.  An Ack has no
//! security header and goes as it is, and so does a beacon when the
//! port names no index key.  A frame heard is heard when it opens and
//! its counter is fresh for the station that sent it on this hop; an
//! Ack, a beacon or a beacon request is heard unsecured too, so that a
//! station can be found, and a beacon request below its sender's counter
//! is heard too, though it teaches nothing of the frames after it.
//!
//! Design: [arngll-security](../docs/design/arngll-security.md)

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use protocol::arngll::beacon::{Beacon, MacCommand, Nonce};
use protocol::arngll::counter::{Exhausted, Own, Peers};
use protocol::arngll::security;
use protocol::arngll::{Direction, FrameInfo, FrameType, KeyId, Security};
use protocol::hamaddr::HamAddr;

use crate::config::ArngllSecurity;

/// How many counters are reserved in the file at a time: a restart
/// skips what is left of a block.
const BLOCK: NonZeroU32 = NonZeroU32::new(1000).unwrap();

/// Why a frame was not sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotSent {
    /// The port shares no key with the station, and names no index key
    /// to send with.
    NoKey(HamAddr),
    /// The frame does not seal.
    Seal(security::Error),
    /// The port's frame counter is used up.
    Exhausted,
    /// The counter could not be reserved in its file.
    Storage(io::ErrorKind),
}

impl fmt::Display for NotSent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoKey(station) => write!(
                f,
                "no key is shared with {}, and none is named to send with",
                station.to_callsign()
            ),
            Self::Seal(e) => e.fmt(f),
            Self::Exhausted => f.write_str("the frame counter is used up"),
            Self::Storage(kind) => write!(f, "the frame counter could not be reserved: {kind}"),
        }
    }
}

/// Why a frame was not heard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotHeard {
    /// The port holds no key the frame is sealed with.
    NoKey,
    /// The frame does not open with the key it names.
    Open(security::Error),
    /// The frame's counter is below the one its sender may use.
    Replay,
    /// The frame is not secured, and is not one a station may send so.
    Unsecured,
    /// The frame's MIC is shorter than the port asks its own to be.
    ShortMic(protocol::arngll::MicLen),
}

impl fmt::Display for NotHeard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoKey => f.write_str("no key it is sealed with"),
            Self::Open(e) => e.fmt(f),
            Self::Replay => f.write_str("its counter was used"),
            Self::Unsecured => f.write_str("it is not secured"),
            Self::ShortMic(len) => {
                write!(f, "its MIC is {} octets, shorter than ours", len.octets())
            }
        }
    }
}

/// A port's keys and frame counters.
pub(crate) struct Port {
    config: ArngllSecurity,
    own: Mutex<Own>,
    peers: Mutex<Peers>,
    /// The nonce this station last asked each peer for a beacon with,
    /// spent when a beacon echoes it, and forgotten when none does.
    asked: Mutex<HashMap<HamAddr, Asked>>,
}

/// How long an ask stands before it is forgotten.
///
/// A peer that has not answered in a minute is not about to, and one
/// ask per address it was heard from would otherwise be kept for
/// every address a holder of the index key cares to send from.
const ASK_LIFETIME: Duration = Duration::from_secs(60);

/// A nonce a peer was asked with, and when.
struct Asked {
    nonce: Nonce,
    at: Instant,
}

impl Port {
    /// Start from the counter `config`'s file says no frame has used, a
    /// missing file being none, reserving a block past it in the file
    /// before any frame is sealed.
    pub(crate) fn start(config: ArngllSecurity) -> io::Result<Self> {
        let file = &config.counter_file;
        let named = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", file.display()));
        let stored = match fs::read_to_string(file) {
            Ok(text) => text.trim().parse().map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: not a frame counter: {e}", file.display()),
                )
            })?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
            Err(e) => return Err(named(e)),
        };
        let (own, reservation) = Own::resume(stored, BLOCK);
        reserve(file, reservation).map_err(named)?;
        Ok(Self {
            config,
            own: Mutex::new(own),
            peers: Mutex::new(Peers::default()),
            asked: Mutex::new(HashMap::new()),
        })
    }

    /// A nonce to ask `peer` for a beacon with, remembered until a
    /// beacon echoes it.
    ///
    /// Asking again before the first is answered asks with the nonce
    /// already outstanding, so a peer whose frames are all refused is
    /// asked once, not once a frame.  An ask nobody answered within
    /// [`ASK_LIFETIME`] of `now` is forgotten, this peer's or any
    /// other's.
    pub(crate) fn ask(&self, peer: HamAddr, now: Instant) -> Option<Nonce> {
        let mut asked = self
            .asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        asked.retain(|_, ask| now.duration_since(ask.at) < ASK_LIFETIME);
        if let Some(outstanding) = asked.get(&peer) {
            return Some(outstanding.nonce.clone());
        }
        // Random, not counted: a beacon answering this nonce is what
        // rolls the peer's replay window back, so a nonce anyone
        // could predict is one anyone could bank an answer to.  The
        // operating system's generator failing is not a state this
        // station can go on from.
        let mut octets = [0u8; 8];
        getrandom::fill(&mut octets).expect("the operating system provides random bytes");
        let nonce = Nonce::new(&octets).expect("eight bytes is a nonce");
        asked.insert(
            peer,
            Asked {
                nonce: nonce.clone(),
                at: now,
            },
        );
        Some(nonce)
    }

    /// How many asks stand.
    #[cfg(test)]
    fn outstanding(&self) -> usize {
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Whether `payload` is a beacon echoing the nonce this station
    /// asked `peer` with, which says where the peer's counter is now.
    /// The nonce is spent, so the same beacon again is a replay.
    fn answers_our_nonce(&self, info: &FrameInfo, payload: &[u8], peer: HamAddr) -> bool {
        if info.frame_type() != FrameType::Beacon {
            return false;
        }
        let Ok(beacon) = Beacon::parse(payload) else {
            return false;
        };
        let Some(echoed) = beacon.nonce else {
            return false;
        };
        let mut asked = self
            .asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if asked.get(&peer).map(|ask| &ask.nonce) != Some(&echoed) {
            return false;
        }
        asked.remove(&peer);
        true
    }

    /// `payload` in the frame `info` says, sealed for the station it
    /// goes to on this hop: the frame's bytes.
    pub(crate) fn seal(&self, info: &FrameInfo, payload: &[u8]) -> Result<Vec<u8>, NotSent> {
        let unsecured = || info.clone().with_security(None).to_vec(payload);
        if info.frame_type() == FrameType::Ack {
            return Ok(unsecured());
        }
        let receiver = receiver(info);
        let (id, key) = match (self.config.pair_keys.get(&receiver), &self.config.send_key) {
            (Some(key), _) => (KeyId::Pair, key),
            (None, Some((index, key))) => (KeyId::Index(*index), key),
            (None, None) if may_go_unsecured(info, payload) => return Ok(unsecured()),
            (None, None) => return Err(NotSent::NoKey(receiver)),
        };
        let counter = self.counter()?;
        let mut wire = info
            .clone()
            .with_security(Some(Security::authenticated(id, counter, self.config.mic)))
            .to_vec(payload);
        security::seal(key, &mut wire).map_err(NotSent::Seal)?;
        Ok(wire)
    }

    /// The payload of `raw`, parsed as `info` and `payload`, when the
    /// frame opens and its counter is fresh, or when it is one a
    /// station may send unsecured.
    pub(crate) fn hear<'a>(
        &self,
        info: &FrameInfo,
        payload: &'a [u8],
        raw: &[u8],
    ) -> Result<Cow<'a, [u8]>, NotHeard> {
        let Some(sealed) = info.security() else {
            return if may_go_unsecured(info, payload) {
                Ok(Cow::Borrowed(payload))
            } else {
                Err(NotHeard::Unsecured)
            };
        };
        let transmitter = transmitter(info);
        let key = match sealed.key() {
            KeyId::Pair => self.config.pair_keys.get(&transmitter),
            KeyId::Index(index) => self.config.index_keys.get(&index),
        }
        .ok_or(NotHeard::NoKey)?;
        let said = sealed.mic_len();
        if said.octets() < self.config.mic.octets() {
            return Err(NotHeard::ShortMic(said));
        }
        let (_, opened) = security::open(key, raw).map_err(NotHeard::Open)?;
        let mut peers = self
            .peers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A beacon request is answered even from a station whose
        // counter went back, as the specification has it; what it says
        // its counter is is not taken, so that one replayed does not
        // open the frames after it to replay too.
        if !peers.take(transmitter, sealed.counter()) {
            // A beacon answering a nonce this station sent says where
            // the peer's counter is now, which is how a peer whose
            // counter went back is found again.
            if self.answers_our_nonce(info, &opened, transmitter) {
                peers.learn(transmitter, sealed.counter());
            } else if !is_beacon_request(info, &opened) {
                return Err(NotHeard::Replay);
            }
        }
        Ok(Cow::Owned(opened))
    }

    /// The counter for the next frame sealed, its reservation stored
    /// first when it needs one.  A counter whose reservation is not
    /// stored is not used.
    fn counter(&self) -> Result<u32, NotSent> {
        let mut own = self
            .own
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = own.clone();
        let (counter, reservation) = own.next(BLOCK).map_err(|Exhausted| NotSent::Exhausted)?;
        if let Some(reservation) = reservation
            && let Err(e) = reserve(&self.config.counter_file, reservation)
        {
            tracing::warn!(file = %self.config.counter_file.display(), error = %e,
                "ARNGLL: the frame counter could not be reserved");
            *own = before;
            return Err(NotSent::Storage(e.kind()));
        }
        Ok(counter)
    }
}

/// The station a frame goes to on this hop.
fn receiver(info: &FrameInfo) -> HamAddr {
    match info.relay() {
        Some((relay, Direction::Inbound)) => relay,
        _ => info.dst(),
    }
}

/// The station that sent a frame on this hop.
fn transmitter(info: &FrameInfo) -> HamAddr {
    match info.relay() {
        Some((relay, Direction::Outbound)) => relay,
        _ => info.src(),
    }
}

/// Whether a frame may go and be heard unsecured: an Ack, which has no
/// security header, and a beacon or a beacon request, by which a
/// station is found.
fn may_go_unsecured(info: &FrameInfo, payload: &[u8]) -> bool {
    match info.frame_type() {
        FrameType::Ack | FrameType::Beacon => true,
        FrameType::MacCommand => is_beacon_request(info, payload),
        FrameType::Data => false,
    }
}

/// Whether a frame is a beacon request.
fn is_beacon_request(info: &FrameInfo, payload: &[u8]) -> bool {
    info.frame_type() == FrameType::MacCommand
        && matches!(
            MacCommand::parse(payload),
            Ok(MacCommand::BeaconRequest { .. })
        )
}

/// Store `reservation` in `file`, whole or not at all, before this
/// returns: written beside it, synced, and renamed over it.
fn reserve(file: &Path, reservation: u32) -> io::Result<()> {
    let mut partial = file.as_os_str().to_owned();
    partial.push(".new");
    let partial = PathBuf::from(partial);
    let mut out = File::create(&partial)?;
    writeln!(out, "{reservation}")?;
    out.sync_all()?;
    fs::rename(&partial, file)?;
    let dir = match file.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use protocol::arngll::beacon::{Beacon, MacCommand, Nonce};
    use protocol::arngll::security::Key;
    use protocol::arngll::{FrameType, KeyId, MicLen};

    use super::*;

    fn addr(call: &str) -> HamAddr {
        HamAddr::try_from_callsign(call).unwrap()
    }

    fn shared() -> Key {
        Key::new(*b"n7lem-nj7p key!!")
    }

    fn for_all() -> Key {
        Key::new(*b"the index key #1")
    }

    fn data(dst: &str, src: &str) -> FrameInfo {
        FrameInfo::data(addr(dst), addr(src), None)
    }

    fn started(security: ArngllSecurity) -> Port {
        Port::start(security).unwrap()
    }

    /// The counter a sealed frame went with.
    fn counter_of(wire: &[u8]) -> u32 {
        FrameInfo::parse(wire)
            .unwrap()
            .0
            .security()
            .unwrap()
            .counter()
    }

    /// What `port` hears of `wire`.
    fn heard<'a>(port: &Port, wire: &'a [u8]) -> Result<Cow<'a, [u8]>, NotHeard> {
        let (info, payload) = FrameInfo::parse(wire).unwrap();
        port.hear(&info, payload, wire)
    }

    fn counter_file(file: &Path) -> String {
        fs::read_to_string(file).unwrap()
    }

    #[test]
    fn a_port_reserves_a_block_of_counters_before_it_seals_and_starts_past_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("vhf.counter");
        let security = || ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared());
        let to_nj7p = data("NJ7P", "N7LEM");

        let port = started(security());
        assert_eq!(counter_file(&file), "1000\n");
        assert_eq!(counter_of(&port.seal(&to_nj7p, b"one").unwrap()), 0);
        drop(port);

        let port = started(security());
        assert_eq!(counter_file(&file), "2000\n", "what was left is skipped");
        for counter in 1000..2000 {
            assert_eq!(counter_of(&port.seal(&to_nj7p, b"on").unwrap()), counter);
        }
        assert_eq!(counter_file(&file), "2000\n");
        assert_eq!(counter_of(&port.seal(&to_nj7p, b"on").unwrap()), 2000);
        assert_eq!(counter_file(&file), "3000\n", "stored before 2000 went");
    }

    #[test]
    fn two_stations_sharing_a_key_hear_each_other_and_a_frame_once() {
        let dir = tempfile::tempdir().unwrap();
        let n7lem =
            started(ArngllSecurity::keyless(dir.path().join("a")).sharing("NJ7P", shared()));
        let nj7p =
            started(ArngllSecurity::keyless(dir.path().join("b")).sharing("N7LEM", shared()));

        let wire = n7lem.seal(&data("NJ7P", "N7LEM"), b"hello").unwrap();
        let (info, payload) = FrameInfo::parse(&wire).unwrap();
        assert_eq!(info.security().map(|s| s.key()), Some(KeyId::Pair));
        assert_eq!(payload, b"hello", "authenticated, not encrypted");
        assert_eq!(heard(&nj7p, &wire), Ok(Cow::Borrowed(&b"hello"[..])));
        assert_eq!(heard(&nj7p, &wire), Err(NotHeard::Replay));

        let again = n7lem.seal(&data("NJ7P", "N7LEM"), b"again").unwrap();
        assert_eq!(heard(&nj7p, &again), Ok(Cow::Borrowed(&b"again"[..])));
        let back = nj7p.seal(&data("N7LEM", "NJ7P"), b"back").unwrap();
        assert_eq!(heard(&n7lem, &back), Ok(Cow::Borrowed(&b"back"[..])));
    }

    #[test]
    fn a_mic_shorter_than_the_port_asks_for_is_not_heard() {
        let dir = tempfile::tempdir().unwrap();
        let short = started(
            ArngllSecurity::keyless(dir.path().join("a"))
                .with_mic(MicLen::Octets4)
                .sharing("NJ7P", shared()),
        );
        let long = started(
            ArngllSecurity::keyless(dir.path().join("b"))
                .with_mic(MicLen::Octets16)
                .sharing("N7LEM", shared()),
        );

        // A port that asks for sixteen octets of MIC hears no frame
        // sealed with four, however well it opens.
        let weak = short.seal(&data("NJ7P", "N7LEM"), b"weak").unwrap();
        assert_eq!(
            heard(&long, &weak),
            Err(NotHeard::ShortMic(MicLen::Octets4))
        );

        // A port that asks for four hears a longer one.
        let strong = long.seal(&data("N7LEM", "NJ7P"), b"strong").unwrap();
        assert_eq!(heard(&short, &strong), Ok(Cow::Borrowed(&b"strong"[..])));
    }

    #[test]
    fn a_frame_altered_sealed_with_another_key_or_by_a_stranger_is_not_heard() {
        let dir = tempfile::tempdir().unwrap();
        let n7lem =
            started(ArngllSecurity::keyless(dir.path().join("a")).sharing("NJ7P", shared()));
        let nj7p =
            started(ArngllSecurity::keyless(dir.path().join("b")).sharing("N7LEM", shared()));
        let impostor = started(
            ArngllSecurity::keyless(dir.path().join("c"))
                .sharing("NJ7P", Key::new(*b"not the real key")),
        );

        let mut altered = n7lem.seal(&data("NJ7P", "N7LEM"), b"hello").unwrap();
        let at = altered.len() - 9;
        altered[at] ^= 0x01;
        assert_eq!(
            heard(&nj7p, &altered),
            Err(NotHeard::Open(security::Error::Forged))
        );

        let forged = impostor.seal(&data("NJ7P", "N7LEM"), b"hello").unwrap();
        assert_eq!(
            heard(&nj7p, &forged),
            Err(NotHeard::Open(security::Error::Forged))
        );

        let stranger = impostor.seal(&data("NJ7P", "W1AW"), b"hello").unwrap();
        assert_eq!(heard(&nj7p, &stranger), Err(NotHeard::NoKey));
    }

    #[test]
    fn a_frame_to_a_station_with_no_pair_key_goes_by_the_index_key_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let keyless =
            started(ArngllSecurity::keyless(dir.path().join("a")).sharing("NJ7P", shared()));
        assert_eq!(
            keyless.seal(&data("W1AW", "N7LEM"), b"hello"),
            Err(NotSent::NoKey(addr("W1AW")))
        );
        let to_all = FrameInfo::data(HamAddr::BROADCAST, addr("N7LEM"), None);
        assert_eq!(
            keyless.seal(&to_all, b"cq"),
            Err(NotSent::NoKey(HamAddr::BROADCAST))
        );

        let n7lem = started(
            ArngllSecurity::keyless(dir.path().join("b"))
                .sharing("NJ7P", shared())
                .sending_by(1, for_all()),
        );
        let w1aw = started(ArngllSecurity::keyless(dir.path().join("c")).indexing(1, for_all()));
        let cq = n7lem.seal(&to_all, b"cq").unwrap();
        assert_eq!(
            FrameInfo::parse(&cq).unwrap().0.security().map(|s| s.key()),
            Some(KeyId::Index(1))
        );
        assert_eq!(heard(&w1aw, &cq), Ok(Cow::Borrowed(&b"cq"[..])));
        let paired = n7lem.seal(&data("NJ7P", "N7LEM"), b"hello").unwrap();
        assert_eq!(
            FrameInfo::parse(&paired)
                .unwrap()
                .0
                .security()
                .map(|s| s.key()),
            Some(KeyId::Pair),
            "a pair key before the index key"
        );
    }

    #[test]
    fn an_ack_goes_as_it_is_and_a_beacon_does_without_an_index_key() {
        let dir = tempfile::tempdir().unwrap();
        let heard_from = data("N7LEM", "NJ7P").with_ack_requested(true);
        let ack =
            protocol::arngll::relay::generate_ack(&heard_from, &heard_from.to_vec(b"x")).unwrap();
        let beacon =
            FrameInfo::data(HamAddr::BROADCAST, addr("N7LEM"), None).as_type(FrameType::Beacon);
        let says = Beacon {
            protocol: 90,
            params: vec![],
            nonce: None,
        }
        .encode();

        let paired =
            started(ArngllSecurity::keyless(dir.path().join("a")).sharing("NJ7P", shared()));
        assert_eq!(paired.seal(&ack, &[]), Ok(ack.to_vec(&[])));
        assert_eq!(paired.seal(&beacon, &says), Ok(beacon.to_vec(&says)));

        let indexed = started(
            ArngllSecurity::keyless(dir.path().join("b"))
                .sharing("NJ7P", shared())
                .sending_by(1, for_all()),
        );
        assert_eq!(indexed.seal(&ack, &[]), Ok(ack.to_vec(&[])));
        let sealed = indexed.seal(&beacon, &says).unwrap();
        assert_eq!(
            FrameInfo::parse(&sealed)
                .unwrap()
                .0
                .security()
                .map(|s| s.key()),
            Some(KeyId::Index(1))
        );
    }

    #[test]
    fn an_unsecured_frame_is_heard_only_when_it_is_an_ack_a_beacon_or_a_beacon_request() {
        let dir = tempfile::tempdir().unwrap();
        let nj7p =
            started(ArngllSecurity::keyless(dir.path().join("b")).sharing("N7LEM", shared()));
        let plain = |info: FrameInfo, payload: &[u8]| info.to_vec(payload);

        let request = MacCommand::BeaconRequest { nonce: None }.encode();
        let report = MacCommand::SignalReportRequest.encode();
        let says = Beacon {
            protocol: 90,
            params: vec![],
            nonce: None,
        }
        .encode();
        let sent = data("N7LEM", "NJ7P").with_ack_requested(true);
        let ack = protocol::arngll::relay::generate_ack(&sent, &sent.to_vec(b"x")).unwrap();

        let data_frame = plain(data("NJ7P", "N7LEM"), b"hello");
        assert_eq!(heard(&nj7p, &data_frame), Err(NotHeard::Unsecured));
        let reported = plain(
            data("NJ7P", "N7LEM").as_type(FrameType::MacCommand),
            &report,
        );
        assert_eq!(heard(&nj7p, &reported), Err(NotHeard::Unsecured));

        let acked = plain(ack, &[]);
        assert_eq!(heard(&nj7p, &acked), Ok(Cow::Borrowed(&[][..])));
        let beaconed = plain(
            FrameInfo::data(HamAddr::BROADCAST, addr("N7LEM"), None).as_type(FrameType::Beacon),
            &says,
        );
        assert_eq!(heard(&nj7p, &beaconed), Ok(Cow::Borrowed(&says[..])));
        let asked = plain(
            FrameInfo::data(HamAddr::BROADCAST, addr("N7LEM"), None).as_type(FrameType::MacCommand),
            &request,
        );
        assert_eq!(heard(&nj7p, &asked), Ok(Cow::Borrowed(&request[..])));
    }

    #[test]
    fn a_beacon_request_below_its_senders_counter_is_heard_and_teaches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        let n7lem_security = || ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared());
        let nj7p =
            started(ArngllSecurity::keyless(dir.path().join("b")).sharing("N7LEM", shared()));
        let to_nj7p = data("NJ7P", "N7LEM");

        let n7lem = started(n7lem_security());
        for _ in 0..3 {
            let wire = n7lem.seal(&to_nj7p, b"early").unwrap();
            assert!(heard(&nj7p, &wire).is_ok());
        }
        drop(n7lem);

        // N7LEM's counter goes back, as when its file is lost.
        fs::remove_file(&file).unwrap();
        let n7lem = started(n7lem_security());
        let stale = n7lem.seal(&to_nj7p, b"stale").unwrap();
        assert_eq!(counter_of(&stale), 0);
        assert_eq!(heard(&nj7p, &stale), Err(NotHeard::Replay));

        let request = MacCommand::BeaconRequest {
            nonce: Some(Nonce::new(&[9, 9]).unwrap()),
        }
        .encode();
        let asked = n7lem
            .seal(&to_nj7p.clone().as_type(FrameType::MacCommand), &request)
            .unwrap();
        assert_eq!(counter_of(&asked), 1);
        assert_eq!(heard(&nj7p, &asked), Ok(Cow::Borrowed(&request[..])));
        let still_stale = n7lem.seal(&to_nj7p, b"still").unwrap();
        assert_eq!(
            heard(&nj7p, &still_stale),
            Err(NotHeard::Replay),
            "a request says nothing of the frames after it"
        );
        assert_eq!(
            heard(&nj7p, &asked),
            Ok(Cow::Borrowed(&request[..])),
            "a request is heard again"
        );
        let fresh = n7lem.seal(&to_nj7p, b"fresh").unwrap();
        assert_eq!(counter_of(&fresh), 3);
        assert_eq!(heard(&nj7p, &fresh), Ok(Cow::Borrowed(&b"fresh"[..])));
    }

    #[test]
    fn a_relay_opens_a_frame_with_the_senders_key_and_seals_it_with_the_next_stations() {
        let dir = tempfile::tempdir().unwrap();
        let first_hop = Key::new(*b"n7lem-vk3xx key!");
        let second_hop = Key::new(*b"vk3xx-nj7p key!!");
        let n7lem = started(
            ArngllSecurity::keyless(dir.path().join("a")).sharing("VK3XX", first_hop.clone()),
        );
        let vk3xx = started(
            ArngllSecurity::keyless(dir.path().join("c"))
                .sharing("N7LEM", first_hop)
                .sharing("NJ7P", second_hop.clone()),
        );
        let nj7p =
            started(ArngllSecurity::keyless(dir.path().join("b")).sharing("VK3XX", second_hop));

        let inbound = FrameInfo::data(
            addr("NJ7P"),
            addr("N7LEM"),
            Some((addr("VK3XX"), Direction::Inbound)),
        );
        let wire = n7lem.seal(&inbound, b"via").unwrap();
        assert_eq!(
            heard(&nj7p, &wire),
            Err(NotHeard::NoKey),
            "N7LEM's to VK3XX"
        );
        let (info, _) = FrameInfo::parse(&wire).unwrap();
        let payload = heard(&vk3xx, &wire).unwrap();
        let relayed = protocol::arngll::relay::relay(&info, &[addr("VK3XX")]).unwrap();
        let onward = vk3xx.seal(&relayed, &payload).unwrap();
        assert_eq!(heard(&nj7p, &onward), Ok(Cow::Borrowed(&b"via"[..])));
    }

    #[test]
    fn a_counter_not_reserved_in_its_file_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let keys = dir.path().join("keys");
        fs::create_dir(&keys).unwrap();
        let file = keys.join("vhf.counter");
        let port = started(ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared()));
        let to_nj7p = data("NJ7P", "N7LEM");
        for counter in 0..1000 {
            assert_eq!(counter_of(&port.seal(&to_nj7p, b"on").unwrap()), counter);
        }

        fs::remove_dir_all(&keys).unwrap();
        let refused = Err(NotSent::Storage(io::ErrorKind::NotFound));
        assert_eq!(port.seal(&to_nj7p, b"on"), refused);
        assert_eq!(port.seal(&to_nj7p, b"on"), refused, "nor the next");

        fs::create_dir(&keys).unwrap();
        assert_eq!(counter_of(&port.seal(&to_nj7p, b"on").unwrap()), 1000);
        assert_eq!(counter_file(&file), "2000\n");
    }

    #[test]
    fn a_used_up_counter_seals_nothing_and_a_file_that_is_no_counter_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("vhf.counter");
        fs::write(&file, "4294967295\n").unwrap();
        let port = started(ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared()));
        assert_eq!(
            port.seal(&data("NJ7P", "N7LEM"), b"no"),
            Err(NotSent::Exhausted)
        );

        fs::write(&file, "not a counter\n").unwrap();
        let refused = Port::start(ArngllSecurity::keyless(file.clone()))
            .err()
            .unwrap();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidData);
        assert_eq!(counter_file(&file), "not a counter\n", "left as it was");
    }

    #[test]
    fn a_nonce_cannot_be_guessed_from_a_stations_state() {
        // Two stations starting from the same counter file are in
        // the same state.  If the nonce came from that state, an
        // attacker who can read it -- or run a second copy -- would
        // know every challenge in advance, and a beacon answering a
        // challenge is what rolls a peer's replay window back.
        let dir = tempfile::tempdir().unwrap();
        let same =
            |name: &str| ArngllSecurity::keyless(dir.path().join(name)).sharing("N7LEM", shared());
        let one = started(same("one.counter"));
        let two = started(same("two.counter"));
        let peer = HamAddr::try_from_callsign("N7LEM").unwrap();
        let first = one.ask(peer, Instant::now()).unwrap();
        assert_ne!(
            first,
            two.ask(peer, Instant::now()).unwrap(),
            "the same state, a different nonce"
        );
        assert_ne!(
            first,
            started(same("three.counter"))
                .ask(peer, Instant::now())
                .unwrap()
        );

        // Asked again before it is answered, a station asks with the
        // nonce already outstanding, not a new one.
        assert_eq!(one.ask(peer, Instant::now()).unwrap(), first);
    }

    /// A beacon a station asked for, echoing the nonce it asked with.
    fn beacon_echoing(nonce: Nonce) -> Vec<u8> {
        Beacon {
            protocol: 1,
            params: Vec::new(),
            nonce: Some(nonce),
        }
        .encode()
    }

    #[test]
    fn a_beacon_echoing_the_nonce_we_asked_with_says_where_a_peer_is_now() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("n7lem.counter");
        let n7lem_security = || ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared());
        let nj7p = started(
            ArngllSecurity::keyless(dir.path().join("nj7p.counter")).sharing("N7LEM", shared()),
        );
        let to_nj7p = data("NJ7P", "N7LEM");

        let n7lem = started(n7lem_security());
        assert!(heard(&nj7p, &n7lem.seal(&to_nj7p, b"early").unwrap()).is_ok());
        drop(n7lem);

        // N7LEM's counter goes back, as when its file is lost.
        fs::remove_file(&file).unwrap();
        let n7lem = started(n7lem_security());
        let stale = n7lem.seal(&to_nj7p, b"stale").unwrap();
        assert_eq!(heard(&nj7p, &stale), Err(NotHeard::Replay));

        // NJ7P asks N7LEM for a beacon, with a nonce of its own.
        let nonce = nj7p
            .ask(addr("N7LEM"), Instant::now())
            .expect("a peer refused is asked");
        let beacon = beacon_echoing(nonce);
        let answer = n7lem
            .seal(&to_nj7p.clone().as_type(FrameType::Beacon), &beacon)
            .unwrap();

        assert_eq!(
            heard(&nj7p, &answer),
            Ok(Cow::Borrowed(&beacon[..])),
            "a beacon echoing our nonce is heard though its counter is behind"
        );
        let after = n7lem.seal(&to_nj7p, b"after").unwrap();
        assert!(
            heard(&nj7p, &after).is_ok(),
            "and the frames after it are heard: the peer is found again"
        );
    }

    #[test]
    fn an_ask_nobody_answers_is_forgotten_after_a_minute() {
        let dir = tempfile::tempdir().unwrap();
        let nj7p = started(
            ArngllSecurity::keyless(dir.path().join("nj7p.counter")).sharing("N7LEM", shared()),
        );
        let t0 = Instant::now();
        let first = nj7p.ask(addr("N7LEM"), t0).unwrap();
        assert_eq!(
            nj7p.ask(addr("N7LEM"), t0 + ASK_LIFETIME - Duration::from_secs(1)),
            Some(first.clone()),
            "asked again while the ask stands, with the nonce outstanding"
        );
        let second = nj7p.ask(addr("N7LEM"), t0 + ASK_LIFETIME).unwrap();
        assert_ne!(
            second, first,
            "the old ask is forgotten, so a new one is made"
        );
        assert_eq!(nj7p.outstanding(), 1, "and the old one is not kept");

        // Asking about one peer sweeps the asks about the others.
        nj7p.ask(addr("W1AW"), t0 + ASK_LIFETIME);
        assert_eq!(nj7p.outstanding(), 2);
        nj7p.ask(addr("K1ABC"), t0 + 2 * ASK_LIFETIME);
        assert_eq!(nj7p.outstanding(), 1, "only the ask just made stands");
    }

    #[test]
    fn a_beacon_nobody_asked_for_moves_no_counter() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("n7lem.counter");
        let n7lem_security = || ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared());
        let nj7p = started(
            ArngllSecurity::keyless(dir.path().join("nj7p.counter")).sharing("N7LEM", shared()),
        );
        let to_nj7p = data("NJ7P", "N7LEM");

        let n7lem = started(n7lem_security());
        for _ in 0..5 {
            assert!(heard(&nj7p, &n7lem.seal(&to_nj7p, b"early").unwrap()).is_ok());
        }
        drop(n7lem);
        fs::remove_file(&file).unwrap();
        let n7lem = started(n7lem_security());

        let unasked = beacon_echoing(Nonce::new(&[1, 2, 3]).unwrap());
        let answer = n7lem
            .seal(&to_nj7p.clone().as_type(FrameType::Beacon), &unasked)
            .unwrap();
        assert_eq!(
            heard(&nj7p, &answer),
            Err(NotHeard::Replay),
            "a nonce this station never sent proves nothing"
        );

        // A nonce is spent when it is answered: the same beacon again
        // is a replay like any other.
        let nonce = nj7p.ask(addr("N7LEM"), Instant::now()).unwrap();
        let beacon = beacon_echoing(nonce);
        let asked_for = n7lem
            .seal(&to_nj7p.clone().as_type(FrameType::Beacon), &beacon)
            .unwrap();
        assert!(heard(&nj7p, &asked_for).is_ok());
        assert_eq!(heard(&nj7p, &asked_for), Err(NotHeard::Replay));
    }
}
