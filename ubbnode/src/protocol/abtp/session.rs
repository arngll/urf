// SPDX-License-Identifier: ISC

//! ABTP session state machine and transfer context.
//!
//! An [`AbtpSession`] manages the lifecycle of an authenticated transfer:
//!
//! 1. **Init**: SRP-6a key exchange derives the shared HMAC session key.
//! 2. **Ready**: Both sides authenticated; ready to begin transfers.
//! 3. **Sending** / **Receiving**: Data frames in flight.
//! 4. **Closed**: Transfer complete or error.
//!
//! The session is sans-IO: it produces [`Action`] values that the caller
//! must execute (send bytes, write to disk, etc.).

use std::collections::{BTreeMap, VecDeque};
use winnow::binary::{le_u16, le_u32, le_u64, length_take, u8 as byte};
use winnow::error::ContextError;
use winnow::prelude::*;

use super::frame::{self, Direction, Frame, FrameHeader, Kind, TransferType};
use urf::types::abtp::Key;

// ---------------------------------------------------------------------------
// Session state
// ---------------------------------------------------------------------------

/// ABTP session state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    /// Authenticated and ready for transfers.
    Ready,
    /// Actively sending data frames.
    Sending,
    /// Actively receiving data frames.
    Receiving,
}

/// Transfer metadata for file or stream transfers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Transfer {
    /// Transfer type.
    pub transfer_type: TransferType,
    /// Transfer direction from our perspective.
    pub direction: Direction,
    /// Filename (for file transfers).
    pub filename: String,
    /// Total size in bytes (0 if unknown / streaming).
    pub total_size: u64,
    /// CRC-32 of the complete transfer data (for integrity verification).
    pub crc32: u32,
    /// Whether payload compression is enabled.
    pub compressed: bool,
}

impl Transfer {
    /// Encode transfer metadata for an INIT frame payload.
    ///
    /// Binary format:
    /// ```text
    /// [1B type][1B direction][1B compressed][4B crc32 LE][8B total_size LE]
    /// [2B filename_len LE][N filename UTF-8]
    /// ```
    pub(crate) fn encode(&self) -> Vec<u8> {
        let name_bytes = self.filename.as_bytes();
        let name_len = name_bytes.len().min(u16::MAX as usize);
        let mut buf = Vec::with_capacity(17 + name_len);
        buf.push(self.transfer_type as u8);
        buf.push(self.direction as u8);
        buf.push(u8::from(self.compressed));
        buf.extend_from_slice(&self.crc32.to_le_bytes());
        buf.extend_from_slice(&self.total_size.to_le_bytes());
        buf.extend_from_slice(&u16::try_from(name_len).unwrap_or(u16::MAX).to_le_bytes());
        buf.extend_from_slice(&name_bytes[..name_len]);
        buf
    }

    /// Decode transfer metadata from an INIT frame payload.
    ///
    /// Returns `None` if the payload is too short or contains invalid
    /// enum values.
    pub(crate) fn decode_init(data: &[u8]) -> Option<Self> {
        let mut input = data;
        let (transfer_type, direction, compressed, crc32, total_size, name) = (
            byte::<_, ContextError>.verify_map(|b| TransferType::try_from(b).ok()),
            byte.verify_map(|b| Direction::try_from(b).ok()),
            byte.map(|b| b != 0),
            le_u32,
            le_u64,
            length_take(le_u16),
        )
            .parse_next(&mut input)
            .ok()?;
        let filename = String::from_utf8_lossy(name).into_owned();
        Some(Self { transfer_type, direction, filename, total_size, crc32, compressed })
    }
}

// ---------------------------------------------------------------------------
// Actions (sans-IO output)
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum Stage {
    Ready,
    Sending(Transfer),
    Receiving(Transfer),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sent {
    pub frames: usize,
    pub crc32: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Exchange {
    number: u16,
    transfer: Transfer,
}

#[derive(Debug)]
struct Unanswered {
    number: u16,
    init: Option<Vec<u8>>,
    last: Vec<u8>,
}

/// A buffered out-of-order frame (payload + flags).
#[derive(Debug, Clone)]
struct BufferedFrame {
    payload: Vec<u8>,
    is_eot: bool,
}

pub(crate) const WINDOW: u16 = 64;

const MAX_REQUESTED: usize = frame::MAX_PAYLOAD_LEN / 2;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Frame(#[from] frame::FrameError),
    #[error("the session is {actual:?}, not {expected:?}")]
    WrongState { expected: State, actual: State },
    #[error("malformed frame: {0}")]
    Malformed(String),
    #[error("no transfer to answer")]
    NoTransfer,
}

/// An action the session wants the caller to perform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    /// Send a frame to the peer (already HMAC-signed, needs COBS framing).
    SendFrame(Vec<u8>),
    /// Deliver received payload data to the application.
    DeliverPayload(Vec<u8>),
    /// Transfer complete — provide the final CRC-32 for verification.
    TransferComplete {
        crc32: u32,
    },
    /// An inbound transfer has been requested (INIT frame received).
    ///
    /// The caller should inspect the transfer metadata and call
    /// [`AbtpSession::begin_receive`] to accept.  Data frames arriving
    /// before `begin_receive` are silently dropped.
    TransferRequested(Transfer),
    Acknowledged {
        crc32: u32,
    },
    Refused(String),
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

/// An ABTP session managing authenticated frame exchange.
///
/// The session is sans-IO: call [`AbtpSession::receive_frame`] with decoded
/// frame bytes, and call [`AbtpSession::send_data`] to enqueue outgoing
/// data.  The session produces [`Action`] values that the caller must
/// execute.
pub(crate) struct AbtpSession {
    stage: Stage,
    /// HMAC-SHA256 session key derived from SRP-6a.
    session_key: Key,
    answering: Option<Exchange>,
    answered: Option<(Exchange, Vec<u8>)>,
    heard_init: u16,
    outgoing: u16,
    init: Option<(u16, Vec<u8>)>,
    unanswered: Option<Unanswered>,
    /// Next sequence number to send.
    next_seq: u16,
    /// Sent frames keyed by sequence number (for retransmission).
    sent_frames: VecDeque<(u16, Vec<u8>)>,
    progress: u16,
    held: VecDeque<(u16, Vec<u8>)>,
    /// Received out-of-order frames keyed by sequence number.
    received_frames: BTreeMap<u16, BufferedFrame>,
    /// Next expected receive sequence number.
    next_expected_seq: u16,
    /// Running CRC-32 of received data.
    rx_crc: crc32fast::Hasher,
    /// Running CRC-32 of sent data.
    tx_crc: crc32fast::Hasher,
    /// Pending actions for the caller.
    actions: Vec<Action>,
}

impl AbtpSession {
    /// Create a new session with the given SRP-derived session key.
    ///
    /// The session starts in [`State::Ready`] (SRP exchange is assumed to
    /// have already completed externally).
    pub(crate) fn new(session_key: &Key) -> Self {
        Self {
            stage: Stage::Ready,
            session_key: session_key.clone(),
            answering: None,
            answered: None,
            heard_init: 0,
            outgoing: 0,
            init: None,
            unanswered: None,
            next_seq: 0,
            sent_frames: VecDeque::new(),
            progress: 0,
            held: VecDeque::new(),
            received_frames: BTreeMap::new(),
            next_expected_seq: 0,
            rx_crc: crc32fast::Hasher::new(),
            tx_crc: crc32fast::Hasher::new(),
            actions: Vec::new(),
        }
    }

    /// Current session state.
    pub(crate) fn state(&self) -> State {
        match self.stage {
            Stage::Ready => State::Ready,
            Stage::Sending(_) => State::Sending,
            Stage::Receiving(_) => State::Receiving,
        }
    }

    /// Drain pending actions.
    pub(crate) fn drain_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    // -----------------------------------------------------------------------
    // Sending
    // -----------------------------------------------------------------------

    /// Send an INIT frame to request a transfer.
    ///
    /// Encodes the transfer metadata and queues an INIT-flagged frame
    /// as [`Action::SendFrame`].  The session remains in [`State::Ready`]
    /// until [`begin_send`](Self::begin_send) is called.
    pub(crate) fn send_init(&mut self, transfer: &Transfer) -> Result<(), Error> {
        self.expect(State::Ready)?;
        let payload = transfer.encode();
        let header = FrameHeader {
            kind: Kind::Init,
            direction: transfer.direction,
            transfer_type: transfer.transfer_type,
            seq: self.outgoing,
            retx_index: 0,
        };
        let frame = Frame { header, payload };
        let encoded = frame.encode(&self.session_key);
        self.init = Some((self.outgoing, encoded.clone()));
        self.actions.push(Action::SendFrame(encoded));
        Ok(())
    }

    /// Begin a new transfer as the sender.
    pub(crate) fn begin_send(&mut self, transfer: Transfer) -> Result<(), Error> {
        self.expect(State::Ready)?;
        self.unanswered = None;
        self.stage = Stage::Sending(transfer);
        self.next_seq = 0;
        self.sent_frames.clear();
        self.progress = 0;
        self.held.clear();
        self.tx_crc = crc32fast::Hasher::new();
        Ok(())
    }

    /// Enqueue a data payload for transmission.
    ///
    /// The payload is split into frames, HMAC-signed, and queued as
    /// [`Action::SendFrame`] actions.  Returns the number of frames produced
    /// and, on the last send, the CRC-32 of everything sent.
    pub(crate) fn send_data(&mut self, data: &[u8], is_last: bool) -> Result<Sent, Error> {
        let Stage::Sending(transfer) = &self.stage else {
            return Err(Error::WrongState { expected: State::Sending, actual: self.state() });
        };
        let (direction, transfer_type, compressed) =
            (transfer.direction, transfer.transfer_type, transfer.compressed);

        self.tx_crc.update(data);
        let chunks: Vec<&[u8]> =
            if data.is_empty() { vec![&[]] } else { data.chunks(frame::MAX_PAYLOAD_LEN).collect() };
        let mut last = None;
        for (index, chunk) in chunks.iter().enumerate() {
            let eot = is_last && index + 1 == chunks.len();
            let kind = Kind::Data { eot, compressed };
            last = Some(self.send_data_frame(kind, direction, transfer_type, chunk));
        }
        let crc32 = is_last.then(|| self.finish_sending(last));
        Ok(Sent { frames: chunks.len(), crc32 })
    }

    fn send_data_frame(
        &mut self,
        kind: Kind,
        direction: Direction,
        transfer_type: TransferType,
        payload: &[u8],
    ) -> Vec<u8> {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        let frame = Frame {
            header: FrameHeader { kind, direction, transfer_type, seq, retx_index: 0 },
            payload: payload.to_vec(),
        };
        let encoded = frame.encode(&self.session_key);
        if seq.wrapping_sub(self.progress) < WINDOW {
            self.sent_frames.push_back((seq, encoded.clone()));
            self.actions.push(Action::SendFrame(encoded.clone()));
        } else {
            self.held.push_back((seq, encoded.clone()));
        }
        encoded
    }

    fn finish_sending(&mut self, last: Option<Vec<u8>>) -> u32 {
        self.stage = Stage::Ready;
        let number = self.outgoing;
        let init = self.init.take().filter(|(n, _)| *n == number).map(|(_, frame)| frame);
        self.unanswered = last.map(|last| Unanswered { number, init, last });
        self.tx_crc.clone().finalize()
    }

    // -----------------------------------------------------------------------
    // Receiving
    // -----------------------------------------------------------------------

    /// Begin receiving a transfer.
    pub(crate) fn begin_receive(&mut self, transfer: Transfer) -> Result<(), Error> {
        self.expect(State::Ready)?;
        self.answering = Some(Exchange { number: self.heard_init, transfer: transfer.clone() });
        self.answered = None;
        self.stage = Stage::Receiving(transfer);
        self.next_expected_seq = 0;
        self.received_frames.clear();
        self.rx_crc = crc32fast::Hasher::new();
        Ok(())
    }

    /// Process a received frame (raw bytes, after COBS decoding).
    ///
    /// Verifies the HMAC, delivers in-order payloads via
    /// [`Action::DeliverPayload`], and buffers out-of-order frames.
    pub(crate) fn receive_frame(&mut self, data: &[u8]) -> Result<(), Error> {
        let decoded = Frame::decode(data, &self.session_key)?;
        let seq = decoded.header.seq;
        match decoded.header.kind {
            Kind::Retransmit => {
                self.handle_retransmit_request(&decoded.payload, decoded.header.retx_index)
            }
            Kind::Ack => self.on_ack(seq, &decoded.payload),
            Kind::Nak => {
                self.on_nak(seq, &decoded.payload);
                Ok(())
            }
            Kind::Init => self.on_init(seq, &decoded.payload),
            Kind::Data { eot, .. } => self.on_data(seq, decoded.payload, eot),
        }
    }

    fn on_ack(&mut self, seq: u16, payload: &[u8]) -> Result<(), Error> {
        let crc32 = <[u8; 4]>::try_from(payload).map_err(|_| {
            Error::Malformed(format!("ACK holds {} bytes, not a CRC-32", payload.len()))
        })?;
        if self.answers(seq) {
            self.actions.push(Action::Acknowledged { crc32: u32::from_le_bytes(crc32) });
        }
        Ok(())
    }

    fn on_nak(&mut self, seq: u16, payload: &[u8]) {
        if self.answers(seq) {
            let reason = String::from_utf8_lossy(payload).into_owned();
            self.actions.push(Action::Refused(reason));
        }
    }

    // INIT frame in Ready state: decode transfer metadata and
    // notify the caller.  The caller decides whether to accept
    // (by calling `begin_receive`).
    fn on_init(&mut self, seq: u16, payload: &[u8]) -> Result<(), Error> {
        let transfer = Transfer::decode_init(payload);
        if let Some(transfer) = &transfer
            && self.repeats_answering(seq, transfer)
        {
            self.answer_again();
            return Ok(());
        }
        self.expect(State::Ready)?;
        if let Some(transfer) = transfer {
            self.heard_init = seq;
            self.answering = Some(Exchange { number: seq, transfer: transfer.clone() });
            self.answered = None;
            self.actions.push(Action::TransferRequested(transfer));
        }
        Ok(())
    }

    fn repeats_answering(&self, seq: u16, transfer: &Transfer) -> bool {
        self.state() != State::Sending
            && self.answering.as_ref().is_some_and(|a| a.number == seq && a.transfer == *transfer)
    }

    fn answer_again(&mut self) {
        if let Some((exchange, frame)) = &self.answered
            && Some(exchange) == self.answering.as_ref()
        {
            self.actions.push(Action::SendFrame(frame.clone()));
        }
    }

    fn on_data(&mut self, seq: u16, payload: Vec<u8>, is_eot: bool) -> Result<(), Error> {
        // Only process data frames in Receiving state.
        if self.state() != State::Receiving {
            return Ok(());
        }

        let ahead = seq.wrapping_sub(self.next_expected_seq);

        if ahead == 0 {
            // In-order delivery.
            self.deliver_in_order(&payload, is_eot);
        } else if ahead <= WINDOW {
            // Out-of-order: buffer for later.
            let repeated =
                self.received_frames.insert(seq, BufferedFrame { payload, is_eot }).is_some();
            if is_eot || repeated {
                self.request_retransmit(seq)?;
            }
        } else if self.next_expected_seq.wrapping_sub(seq) <= WINDOW {
            self.send_request(&[]);
        } else if usize::from(ahead) < MAX_REQUESTED {
            self.request_retransmit(seq.wrapping_add(1))?;
        }
        // Duplicate (seq < next_expected_seq) — silently ignore.

        Ok(())
    }

    fn deliver_in_order(&mut self, payload: &[u8], is_eot: bool) {
        self.deliver_payload(payload);
        self.advance();

        let mut saw_eot = is_eot;

        // Deliver any buffered subsequent frames.
        while let Some(buffered) = self.received_frames.remove(&self.next_expected_seq) {
            self.deliver_payload(&buffered.payload);
            saw_eot |= buffered.is_eot;
            self.advance();
        }

        if saw_eot {
            let crc = self.rx_crc.clone().finalize();
            self.actions.push(Action::TransferComplete { crc32: crc });
            self.stage = Stage::Ready;
        }
    }

    /// Build a retransmit request for missing frames.
    ///
    /// Scans from `next_expected_seq` up to `up_to_seq` and returns the
    /// missing sequence numbers.  If there are gaps, a retransmit request
    /// frame is queued as an [`Action::SendFrame`].
    pub(crate) fn request_retransmit(&mut self, up_to_seq: u16) -> Result<Vec<u16>, Error> {
        self.expect(State::Receiving)?;
        let missing = self.missing_before(up_to_seq);
        if !missing.is_empty() {
            self.send_request(&missing);
        }
        Ok(missing)
    }

    fn missing_before(&self, up_to_seq: u16) -> Vec<u16> {
        let mut missing = Vec::new();
        let mut seq = self.next_expected_seq;
        while seq != up_to_seq {
            if !self.received_frames.contains_key(&seq) {
                missing.push(seq);
            }
            seq = seq.wrapping_add(1);
        }
        missing
    }

    fn advance(&mut self) {
        self.next_expected_seq = self.next_expected_seq.wrapping_add(1);
        if self.next_expected_seq.is_multiple_of(WINDOW / 2) {
            self.send_request(&[]);
        }
    }

    fn send_request(&mut self, missing: &[u16]) {
        let Stage::Receiving(transfer) = &self.stage else {
            return;
        };
        let frame = Frame {
            header: FrameHeader {
                kind: Kind::Retransmit,
                direction: Direction::Pull,
                transfer_type: transfer.transfer_type,
                seq: 0,
                retx_index: self.next_expected_seq,
            },
            payload: frame::encode_retransmit_request(missing),
        };
        let encoded = frame.encode(&self.session_key);
        self.actions.push(Action::SendFrame(encoded));
    }

    pub(crate) fn on_timeout(&mut self) {
        if !self.held.is_empty() {
            let init = self.init.as_ref().map(|(_, frame)| frame);
            let init = init.or(self.unanswered.as_ref().and_then(|u| u.init.as_ref()));
            self.actions.extend(init.cloned().map(Action::SendFrame));
            self.actions
                .extend(self.sent_frames.back().map(|(_, last)| Action::SendFrame(last.clone())));
        } else if let Some(unanswered) = &self.unanswered {
            self.actions.extend(unanswered.init.iter().cloned().map(Action::SendFrame));
            self.actions.push(Action::SendFrame(unanswered.last.clone()));
        }
    }

    pub(crate) fn acknowledge(&mut self, crc32: u32) -> Result<(), Error> {
        self.expect(State::Ready)?;
        self.answer(Kind::Ack, crc32.to_le_bytes().to_vec())
    }

    pub(crate) fn refuse(&mut self, reason: &str) -> Result<(), Error> {
        match self.stage {
            Stage::Ready => {}
            Stage::Receiving(_) => {
                self.received_frames.clear();
                self.stage = Stage::Ready;
            }
            Stage::Sending(_) => {
                return Err(Error::WrongState {
                    expected: State::Receiving,
                    actual: State::Sending,
                });
            }
        }
        self.answer(Kind::Nak, reason.as_bytes().to_vec())
    }

    fn answer(&mut self, kind: Kind, payload: Vec<u8>) -> Result<(), Error> {
        let exchange = self.answering.clone().ok_or(Error::NoTransfer)?;
        let frame = Frame {
            header: FrameHeader {
                kind,
                direction: Direction::Pull,
                transfer_type: exchange.transfer.transfer_type,
                seq: exchange.number,
                retx_index: 0,
            },
            payload,
        };
        let encoded = frame.encode(&self.session_key);
        self.answered = Some((exchange, encoded.clone()));
        self.actions.push(Action::SendFrame(encoded));
        Ok(())
    }

    fn answers(&mut self, number: u16) -> bool {
        if self.unanswered.as_ref().is_none_or(|u| u.number != number) {
            return false;
        }
        self.unanswered = None;
        self.outgoing = self.outgoing.wrapping_add(1);
        true
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    fn expect(&self, expected: State) -> Result<(), Error> {
        if self.state() == expected {
            Ok(())
        } else {
            Err(Error::WrongState { expected, actual: self.state() })
        }
    }

    fn deliver_payload(&mut self, payload: &[u8]) {
        if !payload.is_empty() {
            self.rx_crc.update(payload);
            self.actions.push(Action::DeliverPayload(payload.to_vec()));
        }
    }

    fn handle_retransmit_request(&mut self, payload: &[u8], progress: u16) -> Result<(), Error> {
        let missing = frame::decode_retransmit_request(payload)?;
        self.take_progress(progress);
        for seq in missing {
            if let Some((_, frame_data)) = self.sent_frames.iter().find(|(sent, _)| *sent == seq) {
                self.actions.push(Action::SendFrame(frame_data.clone()));
            }
        }
        self.release_held();
        Ok(())
    }

    fn take_progress(&mut self, progress: u16) {
        if progress.wrapping_sub(self.progress) <= self.next_seq.wrapping_sub(self.progress) {
            self.progress = progress;
        }
        let progress = self.progress;
        self.sent_frames.retain(|(seq, _)| seq.wrapping_sub(progress) < WINDOW);
    }

    fn release_held(&mut self) {
        while let Some(&(seq, _)) = self.held.front()
            && seq.wrapping_sub(self.progress) < WINDOW
        {
            let Some(released) = self.held.pop_front() else { break };
            self.actions.push(Action::SendFrame(released.1.clone()));
            self.sent_frames.push_back(released);
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
