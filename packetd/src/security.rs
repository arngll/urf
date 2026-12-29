// SPDX-License-Identifier: ISC

//! A port's ARNGLL security: the keys it shares, its own frame counter
//! reserved ahead in a file, and the counters its peers have used.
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
use std::fs::{self, File};
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::path::Path;
use std::time::Instant;

use bytes::Bytes;
use protocol::arngll::beacon::{Beacon, MacCommand, Nonce};
use protocol::arngll::counter::{Exhausted, NotFresh, Own, Peers};
use protocol::arngll::relay::Arrived;
use protocol::arngll::security;
use protocol::arngll::{FrameInfo, FrameType, KeyId, NetworkId, Security};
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
    #[error("the port's channel does not hear HDLC, the framing an ARNGLL frame is sent in")]
    HdlcNotHeard,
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
    #[error("it repeats a frame that was acknowledged")]
    Repeat,
    #[error("its sender's counter is not known")]
    Unknown,
    /// The frame is not secured, and is not one a station may send so.
    #[error("it is not secured")]
    Unsecured,
    #[error("it is on network {0:?}, not ours")]
    Network(NetworkId),
    /// The frame's MIC is shorter than the port asks its own to be.
    #[error("its MIC is {} octets, shorter than ours", .0.octets())]
    ShortMic(protocol::arngll::MicLen),
}

impl From<NotFresh> for NotHeard {
    fn from(why: NotFresh) -> Self {
        match why {
            NotFresh::Unknown => Self::Unknown,
            NotFresh::Used => Self::Replay,
            NotFresh::Repeat => Self::Repeat,
        }
    }
}

/// A port's keys and frame counters.
pub(crate) struct Port {
    config: ArngllSecurity,
    own: Mutex<Own>,
    peers: Mutex<Peers>,
}

pub(crate) struct Outgoing<'a> {
    info: FrameInfo,
    octets: Octets<'a>,
}

enum Octets<'a> {
    Unsealed(Bytes),
    Sealed(Sealing<'a>),
}

struct Sealing<'a> {
    port: &'a Port,
    id: KeyId,
    key: &'a security::Key,
    payload: &'a [u8],
}

impl<'a> Outgoing<'a> {
    pub(crate) fn unsealed(info: FrameInfo, raw: Bytes) -> Self {
        Self { info, octets: Octets::Unsealed(raw) }
    }

    pub(crate) fn unsecured(info: FrameInfo, payload: &[u8]) -> Self {
        let info = info.with_security(None);
        let raw = info.to_vec(payload).into();
        Self::unsealed(info, raw)
    }

    pub(crate) fn info(&self) -> &FrameInfo {
        &self.info
    }

    pub(crate) fn send<R>(&self, send: impl FnOnce(Bytes) -> R) -> Result<R, NotSent> {
        let Sealing { port, id, key, payload } = match &self.octets {
            Octets::Unsealed(raw) => return Ok(send(raw.clone())),
            Octets::Sealed(sealing) => sealing,
        };
        let mut own = port.own.lock();
        let counter = port.counter(&mut own)?;
        let security = Security::authenticated(*id, counter, port.config.mic);
        let mut wire = self.info.clone().with_security(Some(security)).to_vec(payload);
        security::seal(key, &mut wire).map_err(NotSent::Seal)?;
        Ok(send(wire.into()))
    }
}

impl Port {
    /// Start from the counter `config`'s file says no frame has used,
    /// reserving a block past it in the file before any frame is
    /// sealed.
    pub(crate) fn start(config: ArngllSecurity) -> io::Result<Self> {
        let file = &config.counter_file;
        let (own, reservation) = Own::resume(stored_counter(file)?, BLOCK);
        reserve(file, reservation).map_err(|e| in_file(file, e.kind(), e))?;
        Ok(Self { config, own: Mutex::new(own), peers: Mutex::new(Peers::default()) })
    }

    pub(crate) fn ask(&self, peer: HamAddr, now: Instant) -> Option<Nonce> {
        self.peers.lock().ask(peer, random_nonce, now)
    }

    pub(crate) fn ours<'a>(
        &'a self,
        info: FrameInfo,
        payload: &'a [u8],
    ) -> Result<Outgoing<'a>, NotSent> {
        let dst = info.dst();
        let (id, key) = match (self.config.pair_keys.get(&dst), &self.config.send_key) {
            (Some(key), _) => (KeyId::Pair, key),
            (None, Some((index, key))) => (KeyId::Index(*index), key),
            (None, None) if may_go_unsecured(&info, payload) => {
                return Ok(Outgoing::unsecured(info, payload));
            }
            (None, None) => return Err(NotSent::NoKey(dst)),
        };
        let sealing = Sealing { port: self, id, key, payload };
        Ok(Outgoing { info, octets: Octets::Sealed(sealing) })
    }

    pub(crate) fn acknowledged(&self, info: &FrameInfo) {
        if let Some(security) = info.security() {
            self.peers.lock().acknowledged(info.src(), security.counter());
        }
    }

    /// The payload of `frame`, when it opens and its counter is fresh,
    /// or when it is one a station may send unsecured.
    pub(crate) fn hear<'a>(
        &self,
        frame: &Arrived<'a>,
        now: Instant,
    ) -> Result<Cow<'a, [u8]>, NotHeard> {
        let (info, payload) = (frame.info(), frame.payload());
        let Some(sealed) = info.security() else {
            return if may_go_unsecured(info, payload) {
                Ok(Cow::Borrowed(payload))
            } else {
                Err(NotHeard::Unsecured)
            };
        };
        let src = info.src();
        let key = match sealed.key() {
            KeyId::Pair => self.config.pair_keys.get(&src),
            KeyId::Index(index) => self.config.index_keys.get(&index),
        }
        .ok_or(NotHeard::NoKey)?;
        let said = sealed.mic_len();
        if said.octets() < self.config.mic.octets() {
            return Err(NotHeard::ShortMic(said));
        }
        let (_, opened) = security::open(key, frame.raw()).map_err(NotHeard::Open)?;
        let mut peers = self.peers.lock();
        // A beacon request is answered even from a station whose
        // counter went back, as the specification has it; what it says
        // its counter is is not taken, so that one replayed does not
        // open the frames after it to replay too.
        if let Err(why) = peers.take(src, sealed.counter()) {
            // A beacon answering a nonce this station sent says where
            // the peer's counter is now, which is how a peer whose
            // counter went back is found again.
            let answers = echoed_nonce(info, &opened)
                .is_some_and(|nonce| peers.answered(src, sealed.counter(), &nonce, now));
            if !answers && !is_beacon_request(info, &opened) {
                return Err(why.into());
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

fn random_nonce() -> Nonce {
    // Random, not counted: a beacon answering this nonce is what
    // rolls the peer's replay window back, so a nonce anyone
    // could predict is one anyone could bank an answer to.  The
    // operating system's generator failing is not a state this
    // station can go on from.
    let mut octets = [0u8; 8];
    getrandom::fill(&mut octets).expect("the operating system provides random bytes");
    Nonce::new(&octets).expect("eight bytes is a nonce")
}

fn echoed_nonce(info: &FrameInfo, payload: &[u8]) -> Option<Nonce> {
    if info.frame_type() != FrameType::Beacon {
        return None;
    }
    Beacon::parse(payload).ok()?.nonce
}

/// Whether a frame may go and be heard unsecured: a beacon or a beacon
/// request, by which a station is found.
fn may_go_unsecured(info: &FrameInfo, payload: &[u8]) -> bool {
    match info.frame_type() {
        FrameType::Beacon => true,
        FrameType::MacCommand => is_beacon_request(info, payload),
        FrameType::Ack | FrameType::Data => false,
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
