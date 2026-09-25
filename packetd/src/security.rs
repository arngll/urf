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

use crate::sync::Mutex;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::path::Path;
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
    pub(crate) fn ask(&self, peer: HamAddr, now: Instant) -> Nonce {
        let mut asked = self
            .asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        asked.retain(|_, ask| now.duration_since(ask.at) < ASK_LIFETIME);
        if let Some(outstanding) = asked.get(&peer) {
            return outstanding.nonce.clone();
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
        nonce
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

#[cfg(all(test, ukza_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
