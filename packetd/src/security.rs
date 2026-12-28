// SPDX-License-Identifier: ISC

//! A port's ARNGLL security: the keys it shares, its own frame counter
//! reserved ahead in a file, and the counters its peers have used
//! (ukza-3fe.4).
//!
//! Every frame the port sends is sealed, authentication only, with
//! the key it shares with the station the frame goes to on this hop,
//! or else with the index key it names for the rest.  An Ack has no
//! security header and goes as it is, and so does a beacon when the
//! port has no key to send it with.  A frame heard is heard when it
//! opens and its counter is fresh for the station that sent it on
//! this hop; an Ack, a beacon or a beacon request is heard unsecured
//! too, so that a station can be found, and a beacon request below
//! its sender's counter is heard too, though it teaches nothing of
//! the frames after it.
//!
//! Design: [arngll-security](/docs/packetd/design/arngll-security.md)

use crate::sync::Mutex;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::path::Path;
use std::time::{Duration, Instant};

use bytes::Bytes;
use protocol::arngll::beacon::{Beacon, MacCommand, Nonce};
use protocol::arngll::counter::{Exhausted, Own, Peers};
use protocol::arngll::security;
use protocol::arngll::{Direction, FrameInfo, FrameType, KeyId, NetworkId, Security};
use urf::arngll::HamAddr;

use crate::config::ArngllSecurity;

/// How many counters are reserved in the file at a time: a restart
/// skips what is left of a block.
const BLOCK: NonZeroU32 = NonZeroU32::new(1000).unwrap();

const MISSING: &str = "the frame counter's file is missing; change the port's keys if they were \
                       ever used, and then begin the file with 0";

/// Why a frame was not sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum NotSent {
    /// The port shares no key with the station, and names no index key
    /// to send with.
    #[error("no key is shared with {}, and none is named to send with", .0.to_callsign())]
    NoKey(HamAddr),
    /// The frame does not seal.
    #[error(transparent)]
    Seal(security::Error),
    /// The port's frame counter is used up.
    #[error("the frame counter is used up")]
    Exhausted,
    /// The counter could not be reserved in its file.
    #[error("the frame counter could not be reserved: {0}")]
    Storage(io::ErrorKind),
}

/// Why a frame was not heard.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum NotHeard {
    /// The port holds no key the frame is sealed with.
    #[error("no key it is sealed with")]
    NoKey,
    /// The frame does not open with the key it names.
    #[error(transparent)]
    Open(security::Error),
    /// The frame's counter is below the one its sender may use.
    #[error("its counter was used")]
    Replay,
    /// The frame is not secured, and is not one a station may send so.
    #[error("it is not secured")]
    Unsecured,
    #[error("it is on network {0:?}, not ours")]
    Network(NetworkId),
    /// The frame's MIC is shorter than the port asks its own to be.
    #[error("its MIC is {} octets, shorter than ours", .0.octets())]
    ShortMic(protocol::arngll::MicLen),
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
    /// Start from the counter `config`'s file says no frame has used,
    /// reserving a block past it in the file before any frame is
    /// sealed.
    pub(crate) fn start(config: ArngllSecurity) -> io::Result<Self> {
        let file = &config.counter_file;
        let (own, reservation) = Own::resume(stored_counter(file)?, BLOCK);
        reserve(file, reservation).map_err(|e| in_file(file, e.kind(), e))?;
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
    /// Asking again before the first is answered gives no nonce, so a
    /// peer whose frames are all refused is asked once, not once a
    /// frame.  An ask nobody answered within [`ASK_LIFETIME`] of `now`
    /// is forgotten, this peer's or any other's.
    pub(crate) fn ask(&self, peer: HamAddr, now: Instant) -> Option<Nonce> {
        let mut asked = self.asked.lock();
        asked.retain(|_, ask| now.duration_since(ask.at) < ASK_LIFETIME);
        if asked.contains_key(&peer) {
            return None;
        }
        // Random, not counted: a beacon answering this nonce is what
        // rolls the peer's replay window back, so a nonce anyone
        // could predict is one anyone could bank an answer to.  The
        // operating system's generator failing is not a state this
        // station can go on from.
        let mut octets = [0u8; 8];
        getrandom::fill(&mut octets).expect("the operating system provides random bytes");
        let nonce = Nonce::new(&octets).expect("eight bytes is a nonce");
        asked.insert(peer, Asked { nonce: nonce.clone(), at: now });
        Some(nonce)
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
        let mut asked = self.asked.lock();
        if asked.get(&peer).map(|ask| &ask.nonce) != Some(&echoed) {
            return false;
        }
        asked.remove(&peer);
        true
    }

    /// Gives `send` `payload` in the frame `info` says, sealed for the
    /// station it goes to on this hop.
    pub(crate) fn seal_and_send<R>(
        &self,
        info: &FrameInfo,
        payload: &[u8],
        send: impl FnOnce(Bytes) -> R,
    ) -> Result<R, NotSent> {
        let unsecured = || Bytes::from(info.clone().with_security(None).to_vec(payload));
        if info.frame_type() == FrameType::Ack {
            return Ok(send(unsecured()));
        }
        let receiver = receiver(info);
        let (id, key) = match (self.config.pair_keys.get(&receiver), &self.config.send_key) {
            (Some(key), _) => (KeyId::Pair, key),
            (None, Some((index, key))) => (KeyId::Index(*index), key),
            (None, None) if may_go_unsecured(info, payload) => return Ok(send(unsecured())),
            (None, None) => return Err(NotSent::NoKey(receiver)),
        };
        let mut own = self.own.lock();
        let counter = self.counter(&mut own)?;
        let mut wire = info
            .clone()
            .with_security(Some(Security::authenticated(id, counter, self.config.mic)))
            .to_vec(payload);
        security::seal(key, &mut wire).map_err(NotSent::Seal)?;
        Ok(send(wire.into()))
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
        let mut peers = self.peers.lock();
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
    fn counter(&self, own: &mut Own) -> Result<u32, NotSent> {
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
pub(crate) fn transmitter(info: &FrameInfo) -> HamAddr {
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
pub(crate) fn is_beacon_request(info: &FrameInfo, payload: &[u8]) -> bool {
    info.frame_type() == FrameType::MacCommand
        && matches!(MacCommand::parse(payload), Ok(MacCommand::BeaconRequest { .. }))
}

pub(crate) fn stored_counter(file: &Path) -> io::Result<u32> {
    let text = fs::read_to_string(file).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => in_file(file, e.kind(), MISSING),
        kind => in_file(file, kind, e),
    })?;
    text.trim()
        .parse()
        .map_err(|e| in_file(file, io::ErrorKind::InvalidData, format!("not a frame counter: {e}")))
}

fn in_file(file: &Path, kind: io::ErrorKind, why: impl std::fmt::Display) -> io::Error {
    io::Error::new(kind, format!("{}: {why}", file.display()))
}

/// Store `reservation` in `file`, whole or not at all, before this
/// returns: written beside it, synced, and renamed over it.
fn reserve(file: &Path, reservation: u32) -> io::Result<()> {
    let dir = match file.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let mut partial = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(partial, "{reservation}")?;
    partial.as_file().sync_all()?;
    partial.persist(file).map_err(|e| e.error)?;
    File::open(dir)?.sync_all()
}

#[cfg(all(test, packetd_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
