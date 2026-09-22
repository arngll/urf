// SPDX-License-Identifier: MIT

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

use super::frame::{self, Direction, Frame, FrameHeader, Kind, TransferType};
use crate::types::abtp::Key;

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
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

impl Default for Transfer {
    fn default() -> Self {
        Self {
            transfer_type: TransferType::Stream,
            direction: Direction::Bidirectional,
            filename: String::new(),
            total_size: 0,
            crc32: 0,
            compressed: false,
        }
    }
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
        buf.extend_from_slice(&(name_len as u16).to_le_bytes());
        buf.extend_from_slice(&name_bytes[..name_len]);
        buf
    }

    /// Decode transfer metadata from an INIT frame payload.
    ///
    /// Returns `None` if the payload is too short or contains invalid
    /// enum values.
    pub(crate) fn decode_init(data: &[u8]) -> Option<Self> {
        if data.len() < 17 {
            return None;
        }
        let transfer_type = TransferType::try_from(data[0]).ok()?;
        let direction = Direction::try_from(data[1]).ok()?;
        let compressed = data[2] != 0;
        let crc32 = u32::from_le_bytes([data[3], data[4], data[5], data[6]]);
        let total_size = u64::from_le_bytes(data[7..15].try_into().unwrap());
        let name_len = u16::from_le_bytes([data[15], data[16]]) as usize;
        if data.len() < 17 + name_len {
            return None;
        }
        let filename = String::from_utf8_lossy(&data[17..17 + name_len]).into_owned();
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

/// A buffered out-of-order frame (payload + flags).
#[derive(Debug, Clone)]
struct BufferedFrame {
    payload: Vec<u8>,
    is_eot: bool,
}

pub(crate) const WINDOW: u16 = 64;

pub(crate) const RETX_CACHE: usize = 2 * WINDOW as usize;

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
pub struct AbtpSession {
    stage: Stage,
    /// HMAC-SHA256 session key derived from SRP-6a.
    session_key: Key,
    answering: Option<TransferType>,
    /// Next sequence number to send.
    next_seq: u16,
    /// Sent frames keyed by sequence number (for retransmission).
    sent_frames: VecDeque<(u16, Vec<u8>)>,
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
            next_seq: 0,
            sent_frames: VecDeque::new(),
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

    /// Current transfer metadata.
    pub fn transfer(&self) -> Option<&Transfer> {
        match &self.stage {
            Stage::Ready => None,
            Stage::Sending(transfer) | Stage::Receiving(transfer) => Some(transfer),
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
            seq: 0,
            retx_index: 0,
        };
        let frame = Frame { header, payload };
        let encoded = frame.encode(&self.session_key);
        self.actions.push(Action::SendFrame(encoded));
        Ok(())
    }

    /// Begin a new transfer as the sender.
    pub(crate) fn begin_send(&mut self, transfer: Transfer) -> Result<(), Error> {
        self.expect(State::Ready)?;
        self.answering = Some(transfer.transfer_type);
        self.stage = Stage::Sending(transfer);
        self.next_seq = 0;
        self.sent_frames.clear();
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
        let mut count = 0;

        let chunks: Vec<&[u8]> =
            if data.is_empty() { vec![&[]] } else { data.chunks(frame::MAX_PAYLOAD_LEN).collect() };
        for (index, chunk) in chunks.iter().enumerate() {
            let is_final_chunk = index + 1 == chunks.len();
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);

            let frame = Frame {
                header: FrameHeader {
                    kind: Kind::Data { eot: is_final_chunk && is_last, compressed },
                    direction,
                    transfer_type,
                    seq,
                    retx_index: 0,
                },
                payload: chunk.to_vec(),
            };

            let encoded = frame.encode(&self.session_key);
            self.sent_frames.push_back((seq, encoded.clone()));
            if self.sent_frames.len() > RETX_CACHE {
                self.sent_frames.pop_front();
            }
            self.actions.push(Action::SendFrame(encoded));
            count += 1;
        }

        let crc32 = is_last.then(|| {
            self.stage = Stage::Ready;
            self.tx_crc.clone().finalize()
        });

        Ok(Sent { frames: count, crc32 })
    }

    // -----------------------------------------------------------------------
    // Receiving
    // -----------------------------------------------------------------------

    /// Begin receiving a transfer.
    pub(crate) fn begin_receive(&mut self, transfer: Transfer) -> Result<(), Error> {
        self.expect(State::Ready)?;
        self.answering = Some(transfer.transfer_type);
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

        let is_eot = match decoded.header.kind {
            Kind::Retransmit => return self.handle_retransmit_request(&decoded.payload),
            Kind::Ack => {
                let crc32 = <[u8; 4]>::try_from(decoded.payload.as_slice()).map_err(|_| {
                    Error::Malformed(format!(
                        "ACK holds {} bytes, not a CRC-32",
                        decoded.payload.len()
                    ))
                })?;
                self.actions.push(Action::Acknowledged { crc32: u32::from_le_bytes(crc32) });
                return Ok(());
            }
            Kind::Nak => {
                let reason = String::from_utf8_lossy(&decoded.payload).into_owned();
                self.actions.push(Action::Refused(reason));
                return Ok(());
            }
            // INIT frame in Ready state: decode transfer metadata and
            // notify the caller.  The caller decides whether to accept
            // (by calling `begin_receive`).
            Kind::Init => {
                self.expect(State::Ready)?;
                if let Some(transfer) = Transfer::decode_init(&decoded.payload) {
                    self.answering = Some(transfer.transfer_type);
                    self.actions.push(Action::TransferRequested(transfer));
                }
                return Ok(());
            }
            Kind::Data { eot, .. } => eot,
        };

        // Only process data frames in Receiving state.
        if self.state() != State::Receiving {
            return Ok(());
        }

        let seq = decoded.header.seq;
        let ahead = seq.wrapping_sub(self.next_expected_seq);

        if ahead == 0 {
            // In-order delivery.
            self.deliver_payload(&decoded.payload);
            self.next_expected_seq = self.next_expected_seq.wrapping_add(1);

            let mut saw_eot = is_eot;

            // Deliver any buffered subsequent frames.
            while let Some(buffered) = self.received_frames.remove(&self.next_expected_seq) {
                self.deliver_payload(&buffered.payload);
                if buffered.is_eot {
                    saw_eot = true;
                }
                self.next_expected_seq = self.next_expected_seq.wrapping_add(1);
            }

            if saw_eot {
                let crc = self.rx_crc.clone().finalize();
                self.actions.push(Action::TransferComplete { crc32: crc });
                self.stage = Stage::Ready;
            }
        } else if ahead <= WINDOW {
            // Out-of-order: buffer for later.
            self.received_frames.insert(seq, BufferedFrame { payload: decoded.payload, is_eot });
            if is_eot {
                self.request_retransmit(seq)?;
            }
        } else if ahead < 0x8000 {
            self.request_retransmit(seq.wrapping_add(1))?;
        }
        // Duplicate (seq < next_expected_seq) — silently ignore.

        Ok(())
    }

    /// Build a retransmit request for missing frames.
    ///
    /// Scans from `next_expected_seq` up to `up_to_seq` and returns the
    /// missing sequence numbers.  If there are gaps, a retransmit request
    /// frame is queued as an [`Action::SendFrame`].
    pub(crate) fn request_retransmit(&mut self, up_to_seq: u16) -> Result<Vec<u16>, Error> {
        let Stage::Receiving(transfer) = &self.stage else {
            return Err(Error::WrongState { expected: State::Receiving, actual: self.state() });
        };
        let transfer_type = transfer.transfer_type;
        let mut missing = Vec::new();
        let mut seq = self.next_expected_seq;
        while seq != up_to_seq {
            if !self.received_frames.contains_key(&seq) {
                missing.push(seq);
            }
            seq = seq.wrapping_add(1);
        }

        if !missing.is_empty() {
            let payload = frame::encode_retransmit_request(&missing);
            let frame = Frame {
                header: FrameHeader {
                    kind: Kind::Retransmit,
                    direction: Direction::Pull,
                    transfer_type,
                    seq: 0,
                    retx_index: self.next_expected_seq,
                },
                payload,
            };
            let encoded = frame.encode(&self.session_key);
            self.actions.push(Action::SendFrame(encoded));
        }

        Ok(missing)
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
        let transfer_type = self.answering.ok_or(Error::NoTransfer)?;
        let frame = Frame {
            header: FrameHeader {
                kind,
                direction: Direction::Pull,
                transfer_type,
                seq: 0,
                retx_index: 0,
            },
            payload,
        };
        self.actions.push(Action::SendFrame(frame.encode(&self.session_key)));
        Ok(())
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

    fn handle_retransmit_request(&mut self, payload: &[u8]) -> Result<(), Error> {
        for seq in frame::decode_retransmit_request(payload)? {
            if let Some((_, frame_data)) = self.sent_frames.iter().find(|(sent, _)| *sent == seq) {
                self.actions.push(Action::SendFrame(frame_data.clone()));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key() -> Key {
        Key::from([0xCC; 32])
    }

    fn make_transfer() -> Transfer {
        Transfer {
            transfer_type: TransferType::File,
            direction: Direction::Push,
            filename: "test.txt".into(),
            total_size: 0,
            crc32: 0,
            compressed: false,
        }
    }

    #[test]
    fn session_starts_ready() {
        let session = AbtpSession::new(&test_key());
        assert_eq!(session.state(), State::Ready);
    }

    #[test]
    fn send_single_frame() {
        let mut session = AbtpSession::new(&test_key());
        session.begin_send(make_transfer()).unwrap();
        assert_eq!(session.state(), State::Sending);

        let sent = session.send_data(b"hello", true).unwrap();
        assert_eq!(sent.frames, 1);
        assert_eq!(session.state(), State::Ready);

        let actions = session.drain_actions();
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], Action::SendFrame(_)));
    }

    #[test]
    fn send_multiple_frames_returns_to_ready() {
        let mut session = AbtpSession::new(&test_key());
        session.begin_send(make_transfer()).unwrap();

        session.send_data(b"chunk1", false).unwrap();
        assert_eq!(session.state(), State::Sending);

        session.send_data(b"chunk2", true).unwrap();
        assert_eq!(session.state(), State::Ready);

        let actions = session.drain_actions();
        assert_eq!(actions.len(), 2);
    }

    #[test]
    fn receive_in_order() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        let mut receiver = AbtpSession::new(&key);

        sender.begin_send(make_transfer()).unwrap();
        sender.send_data(b"data1", false).unwrap();
        sender.send_data(b"data2", true).unwrap();
        let send_actions = sender.drain_actions();

        receiver.begin_receive(make_transfer()).unwrap();
        for action in &send_actions {
            if let Action::SendFrame(frame_data) = action {
                receiver.receive_frame(frame_data).unwrap();
            }
        }

        let rx_actions = receiver.drain_actions();
        let payloads: Vec<&[u8]> = rx_actions
            .iter()
            .filter_map(|a| match a {
                Action::DeliverPayload(p) => Some(p.as_slice()),
                _ => None,
            })
            .collect();
        assert_eq!(payloads, vec![b"data1".as_slice(), b"data2".as_slice()]);

        // Should have a TransferComplete action.
        assert!(rx_actions.iter().any(|a| matches!(a, Action::TransferComplete { .. })));
        assert_eq!(receiver.state(), State::Ready);
    }

    #[test]
    fn receive_out_of_order_buffers() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        let mut receiver = AbtpSession::new(&key);

        sender.begin_send(make_transfer()).unwrap();
        sender.send_data(b"frame0", false).unwrap();
        sender.send_data(b"frame1", false).unwrap();
        sender.send_data(b"frame2", true).unwrap();
        let send_actions = sender.drain_actions();

        receiver.begin_receive(make_transfer()).unwrap();

        // Deliver frame2 first (out of order).
        if let Action::SendFrame(ref data) = send_actions[2] {
            receiver.receive_frame(data).unwrap();
        }
        // No payload delivered yet (waiting for frame0).
        assert!(receiver.drain_actions().iter().all(|a| !matches!(a, Action::DeliverPayload(_))));

        // Deliver frame0.
        if let Action::SendFrame(ref data) = send_actions[0] {
            receiver.receive_frame(data).unwrap();
        }
        // frame0 delivered, but frame1 still missing.
        let actions = receiver.drain_actions();
        assert_eq!(actions.iter().filter(|a| matches!(a, Action::DeliverPayload(_))).count(), 1);

        // Deliver frame1 — should trigger delivery of frame1 + buffered frame2.
        if let Action::SendFrame(ref data) = send_actions[1] {
            receiver.receive_frame(data).unwrap();
        }
        let actions = receiver.drain_actions();
        let payloads: Vec<&[u8]> = actions
            .iter()
            .filter_map(|a| match a {
                Action::DeliverPayload(p) => Some(p.as_slice()),
                _ => None,
            })
            .collect();
        assert_eq!(payloads, vec![b"frame1".as_slice(), b"frame2".as_slice()]);
        assert!(actions.iter().any(|a| matches!(a, Action::TransferComplete { .. })));
    }

    #[test]
    fn retransmit_request() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        let mut receiver = AbtpSession::new(&key);

        sender.begin_send(make_transfer()).unwrap();
        sender.send_data(b"f0", false).unwrap();
        sender.send_data(b"f1", false).unwrap();
        sender.send_data(b"f2", false).unwrap();
        sender.send_data(b"f3", true).unwrap();
        let _ = sender.drain_actions();

        receiver.begin_receive(make_transfer()).unwrap();
        let missing = receiver.request_retransmit(4).unwrap();
        assert_eq!(missing, vec![0, 1, 2, 3]);

        // The request should have produced a SendFrame action.
        let actions = receiver.drain_actions();
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], Action::SendFrame(_)));
    }

    #[test]
    fn retransmit_response() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);

        sender.begin_send(make_transfer()).unwrap();
        sender.send_data(b"f0", false).unwrap();
        sender.send_data(b"f1", true).unwrap();
        let _ = sender.drain_actions();

        // Build a retransmit request for seq 0.
        let retx_payload = frame::encode_retransmit_request(&[0]);
        let retx_frame = Frame {
            header: FrameHeader {
                kind: Kind::Retransmit,
                direction: Direction::Pull,
                transfer_type: TransferType::File,
                seq: 0,
                retx_index: 0,
            },
            payload: retx_payload,
        };
        let retx_encoded = retx_frame.encode(&key);

        // Sender processes the retransmit request.
        sender.receive_frame(&retx_encoded).unwrap();
        let actions = sender.drain_actions();
        // Should resend frame 0.
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], Action::SendFrame(_)));
    }

    #[test]
    fn crc32_matches_between_sender_and_receiver() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        let mut receiver = AbtpSession::new(&key);

        let data = b"CRC32 integrity test data";
        let expected_crc = {
            let mut hasher = crc32fast::Hasher::new();
            hasher.update(data);
            hasher.finalize()
        };

        sender.begin_send(make_transfer()).unwrap();
        let finished = sender.send_data(data, true).unwrap();
        assert_eq!(finished.crc32, Some(expected_crc));

        let send_actions = sender.drain_actions();
        receiver.begin_receive(make_transfer()).unwrap();
        for action in &send_actions {
            if let Action::SendFrame(frame_data) = action {
                receiver.receive_frame(frame_data).unwrap();
            }
        }

        let rx_actions = receiver.drain_actions();
        let rx_crc = rx_actions
            .iter()
            .find_map(|a| match a {
                Action::TransferComplete { crc32 } => Some(*crc32),
                _ => None,
            })
            .unwrap();
        assert_eq!(rx_crc, expected_crc);
    }

    #[test]
    fn wrong_session_key_rejects_frame() {
        let key_a = Key::from([0xAA; 32]);
        let key_b = Key::from([0xBB; 32]);
        let mut sender = AbtpSession::new(&key_a);
        let mut receiver = AbtpSession::new(&key_b);

        sender.begin_send(make_transfer()).unwrap();
        sender.send_data(b"mismatch", true).unwrap();
        let send_actions = sender.drain_actions();

        receiver.begin_receive(make_transfer()).unwrap();
        if let Action::SendFrame(ref data) = send_actions[0] {
            let result = receiver.receive_frame(data);
            assert!(result.is_err());
        }
    }

    #[test]
    fn duplicate_frames_ignored() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        let mut receiver = AbtpSession::new(&key);

        sender.begin_send(make_transfer()).unwrap();
        sender.send_data(b"data", true).unwrap();
        let send_actions = sender.drain_actions();

        receiver.begin_receive(make_transfer()).unwrap();

        // Deliver same frame twice.
        if let Action::SendFrame(ref data) = send_actions[0] {
            receiver.receive_frame(data).unwrap();
            receiver.receive_frame(data).unwrap();
        }

        let actions = receiver.drain_actions();
        let deliver_count =
            actions.iter().filter(|a| matches!(a, Action::DeliverPayload(_))).count();
        assert_eq!(deliver_count, 1, "duplicate frames should be ignored");
    }

    #[test]
    fn stream_mode_bidirectional() {
        let key = test_key();
        let mut session = AbtpSession::new(&key);

        let transfer = Transfer {
            transfer_type: TransferType::Stream,
            direction: Direction::Bidirectional,
            ..Transfer::default()
        };
        session.begin_send(transfer).unwrap();
        session.send_data(b"command", true).unwrap();

        let actions = session.drain_actions();
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], Action::SendFrame(_)));
    }

    #[test]
    fn end_to_end_with_cobs_framing() {
        use super::super::framing;

        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        let mut receiver = AbtpSession::new(&key);
        // Sender produces frames.
        sender.begin_send(make_transfer()).unwrap();
        sender.send_data(b"hello ABTP", true).unwrap();
        let send_actions = sender.drain_actions();

        // COBS-encode and transmit over the "wire".
        let mut wire_bytes = Vec::new();
        for action in &send_actions {
            if let Action::SendFrame(frame_data) = action {
                wire_bytes.extend_from_slice(&framing::encode(frame_data));
            }
        }

        // Receiver deframes and processes.
        receiver.begin_receive(make_transfer()).unwrap();
        let mut buf = bytes::BytesMut::new();
        buf.extend_from_slice(&wire_bytes);
        let mut dec = framing::frames();
        let mut frames = Vec::new();
        while let Ok(Some(f)) = tokio_util::codec::Decoder::decode(&mut dec, &mut buf) {
            frames.push(f);
        }
        for frame_data in &frames {
            receiver.receive_frame(frame_data).unwrap();
        }

        let rx_actions = receiver.drain_actions();
        let payload = rx_actions
            .iter()
            .find_map(|a| match a {
                Action::DeliverPayload(p) => Some(p.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(payload, b"hello ABTP");
        assert!(rx_actions.iter().any(|a| matches!(a, Action::TransferComplete { .. })));
    }

    // ── usrv-ruv.1 ─────────────────────────────────────────────

    fn frames_of(actions: &[Action], key: &Key) -> Vec<Frame> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::SendFrame(data) => Some(Frame::decode(data, key).unwrap()),
                _ => None,
            })
            .collect()
    }

    fn receive_all(receiver: &mut AbtpSession, actions: &[Action]) -> Vec<Action> {
        for action in actions {
            if let Action::SendFrame(data) = action {
                receiver.receive_frame(data).unwrap();
            }
        }
        receiver.drain_actions()
    }

    fn payloads(actions: &[Action]) -> Vec<u8> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::DeliverPayload(p) => Some(p.as_slice()),
                _ => None,
            })
            .flatten()
            .copied()
            .collect()
    }

    fn completions(actions: &[Action]) -> usize {
        actions.iter().filter(|a| matches!(a, Action::TransferComplete { .. })).count()
    }

    #[test]
    fn eot_is_set_on_the_last_chunk_only() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        let data = vec![0x5A; 2 * frame::MAX_PAYLOAD_LEN + 10];
        sender.begin_send(make_transfer()).unwrap();
        assert_eq!(sender.send_data(&data, true).unwrap().frames, 3);
        let actions = sender.drain_actions();

        let eots: Vec<bool> = frames_of(&actions, &key)
            .iter()
            .map(|f| matches!(f.header.kind, Kind::Data { eot: true, .. }))
            .collect();
        assert_eq!(eots, vec![false, false, true]);

        let mut receiver = AbtpSession::new(&key);
        receiver.begin_receive(make_transfer()).unwrap();
        let received = receive_all(&mut receiver, &actions);
        assert_eq!(payloads(&received), data);
        assert_eq!(completions(&received), 1);
        assert_eq!(receiver.state(), State::Ready);
    }

    #[test]
    fn an_empty_last_send_still_ends_the_transfer() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        sender.begin_send(make_transfer()).unwrap();
        sender.send_data(b"body", false).unwrap();
        assert_eq!(sender.send_data(b"", true).unwrap().frames, 1);
        let actions = sender.drain_actions();
        let frames = frames_of(&actions, &key);
        assert_eq!(frames.len(), 2);
        assert!(frames[1].payload.is_empty());
        assert_eq!(frames[1].header.kind, Kind::Data { eot: true, compressed: false });

        let mut receiver = AbtpSession::new(&key);
        receiver.begin_receive(make_transfer()).unwrap();
        let received = receive_all(&mut receiver, &actions);
        assert_eq!(payloads(&received), b"body");
        assert_eq!(completions(&received), 1);
    }

    #[test]
    fn a_call_in_the_wrong_state_is_an_error_not_a_panic() {
        let mut session = AbtpSession::new(&test_key());
        assert_eq!(
            session.send_data(b"x", true),
            Err(Error::WrongState { expected: State::Sending, actual: State::Ready })
        );
        session.begin_send(make_transfer()).unwrap();
        assert_eq!(
            session.begin_send(make_transfer()),
            Err(Error::WrongState { expected: State::Ready, actual: State::Sending })
        );
        assert_eq!(
            session.begin_receive(make_transfer()),
            Err(Error::WrongState { expected: State::Ready, actual: State::Sending })
        );
        assert_eq!(
            session.send_init(&make_transfer()),
            Err(Error::WrongState { expected: State::Ready, actual: State::Sending })
        );
        assert_eq!(session.state(), State::Sending);
    }

    #[test]
    fn an_init_frame_mid_transfer_is_an_error() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        sender.send_init(&make_transfer()).unwrap();
        let init = sender.drain_actions();
        let mut receiver = AbtpSession::new(&key);
        receiver.begin_receive(make_transfer()).unwrap();
        let Action::SendFrame(data) = &init[0] else { panic!() };
        assert_eq!(
            receiver.receive_frame(data),
            Err(Error::WrongState { expected: State::Ready, actual: State::Receiving })
        );
    }

    #[test]
    fn the_retransmit_cache_holds_only_the_last_frames() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        sender.begin_send(make_transfer()).unwrap();
        for i in 0..RETX_CACHE + 5 {
            sender.send_data(&[i as u8], i == RETX_CACHE + 4).unwrap();
        }
        let _ = sender.drain_actions();

        let request = |seqs: &[u16]| {
            Frame {
                header: FrameHeader {
                    kind: Kind::Retransmit,
                    direction: Direction::Pull,
                    transfer_type: TransferType::File,
                    seq: 0,
                    retx_index: 0,
                },
                payload: frame::encode_retransmit_request(seqs),
            }
            .encode(&key)
        };
        sender.receive_frame(&request(&[0, 4])).unwrap();
        assert_eq!(sender.drain_actions(), vec![]);
        sender.receive_frame(&request(&[5, RETX_CACHE as u16 + 4])).unwrap();
        let resent = frames_of(&sender.drain_actions(), &key);
        assert_eq!(resent.len(), 2);
        assert_eq!(resent[0].header.seq, 5);
        assert_eq!(resent[1].header.seq, RETX_CACHE as u16 + 4);
    }

    #[test]
    fn an_out_of_order_eot_asks_for_what_is_missing() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        sender.begin_send(make_transfer()).unwrap();
        sender.send_data(b"f0", false).unwrap();
        sender.send_data(b"f1", false).unwrap();
        sender.send_data(b"f2", true).unwrap();
        let sent = sender.drain_actions();

        let mut receiver = AbtpSession::new(&key);
        receiver.begin_receive(make_transfer()).unwrap();
        let Action::SendFrame(last) = &sent[2] else { panic!() };
        receiver.receive_frame(last).unwrap();
        let asked = frames_of(&receiver.drain_actions(), &key);
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].header.kind, Kind::Retransmit);
        assert_eq!(frame::decode_retransmit_request(&asked[0].payload), Ok(vec![0, 1]));

        let received = receive_all(&mut receiver, &sent[..2]);
        assert_eq!(payloads(&received), b"f0f1f2");
        assert_eq!(completions(&received), 1);
    }

    #[test]
    fn a_frame_too_far_ahead_is_dropped_and_the_gap_requested() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        sender.begin_send(make_transfer()).unwrap();
        for i in 0..=WINDOW + 1 {
            sender.send_data(&[i as u8], i == WINDOW + 1).unwrap();
        }
        let sent = sender.drain_actions();

        let mut receiver = AbtpSession::new(&key);
        receiver.begin_receive(make_transfer()).unwrap();
        let Action::SendFrame(far) = &sent[WINDOW as usize + 1] else { panic!() };
        receiver.receive_frame(far).unwrap();
        let asked = frames_of(&receiver.drain_actions(), &key);
        assert_eq!(asked.len(), 1);
        assert_eq!(
            frame::decode_retransmit_request(&asked[0].payload),
            Ok((0..=WINDOW + 1).collect::<Vec<u16>>())
        );

        let received = receive_all(&mut receiver, &sent);
        assert_eq!(payloads(&received), (0..=WINDOW + 1).map(|i| i as u8).collect::<Vec<u8>>());
        assert_eq!(completions(&received), 1);
    }

    // ── usrv-ruv.2 ─────────────────────────────────────────────

    fn completed(actions: &[Action]) -> u32 {
        actions
            .iter()
            .find_map(|a| match a {
                Action::TransferComplete { crc32 } => Some(*crc32),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn an_acknowledgment_names_the_crc_of_what_arrived() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        let mut receiver = AbtpSession::new(&key);
        sender.begin_send(make_transfer()).unwrap();
        let finished = sender.send_data(b"mail", true).unwrap();
        let sent = sender.drain_actions();
        receiver.begin_receive(make_transfer()).unwrap();
        let crc = completed(&receive_all(&mut receiver, &sent));
        assert_eq!(finished.crc32, Some(crc));

        receiver.acknowledge(crc).unwrap();
        let ack = receiver.drain_actions();
        let frames = frames_of(&ack, &key);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].header.kind, Kind::Ack);
        assert_eq!(frames[0].payload, crc.to_le_bytes());

        assert_eq!(receive_all(&mut sender, &ack), vec![Action::Acknowledged { crc32: crc }]);
        assert_eq!(sender.state(), State::Ready);
    }

    #[test]
    fn a_refusal_names_its_reason() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        let mut receiver = AbtpSession::new(&key);
        sender.begin_send(make_transfer()).unwrap();
        sender.send_data(b"mail", true).unwrap();
        receiver.begin_receive(make_transfer()).unwrap();
        receive_all(&mut receiver, &sender.drain_actions());

        receiver.refuse("no room").unwrap();
        let nak = receiver.drain_actions();
        let frames = frames_of(&nak, &key);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].header.kind, Kind::Nak);
        assert_eq!(frames[0].payload, b"no room");

        assert_eq!(receive_all(&mut sender, &nak), vec![Action::Refused("no room".into())]);
    }

    #[test]
    fn a_receiver_may_refuse_mid_transfer_and_is_ready_again() {
        let key = test_key();
        let mut receiver = AbtpSession::new(&key);
        receiver.begin_receive(make_transfer()).unwrap();
        receiver.refuse("no room").unwrap();
        assert_eq!(receiver.state(), State::Ready);
        assert_eq!(frames_of(&receiver.drain_actions(), &key)[0].header.kind, Kind::Nak);
    }

    #[test]
    fn acknowledging_while_receiving_is_an_error() {
        let mut receiver = AbtpSession::new(&test_key());
        receiver.begin_receive(make_transfer()).unwrap();
        assert_eq!(
            receiver.acknowledge(0),
            Err(Error::WrongState { expected: State::Ready, actual: State::Receiving })
        );
    }

    #[test]
    fn a_short_acknowledgment_is_malformed() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        let short = Frame {
            header: FrameHeader {
                kind: Kind::Ack,
                direction: Direction::Pull,
                transfer_type: TransferType::File,
                seq: 0,
                retx_index: 0,
            },
            payload: vec![1, 2],
        }
        .encode(&key);
        assert_eq!(
            sender.receive_frame(&short),
            Err(Error::Malformed("ACK holds 2 bytes, not a CRC-32".into()))
        );
    }

    // ── Transfer encode/decode ─────────────────────────────────

    #[test]
    fn transfer_round_trip() {
        let transfer = Transfer {
            transfer_type: TransferType::Mail,
            direction: Direction::Push,
            filename: "msg_12345.eml".into(),
            total_size: 4096,
            crc32: 0xDEADBEEF,
            compressed: true,
        };

        let encoded = transfer.encode();
        let decoded = Transfer::decode_init(&encoded).unwrap();
        assert_eq!(decoded, transfer);
    }

    #[test]
    fn transfer_decode_empty_filename() {
        let transfer = Transfer {
            transfer_type: TransferType::Text,
            direction: Direction::Bidirectional,
            filename: String::new(),
            total_size: 0,
            crc32: 0,
            compressed: false,
        };

        let encoded = transfer.encode();
        let decoded = Transfer::decode_init(&encoded).unwrap();
        assert_eq!(decoded, transfer);
    }

    #[test]
    fn transfer_decode_too_short() {
        let data = [0u8; 10];
        assert!(Transfer::decode_init(&data).is_none());
    }

    #[test]
    fn transfer_decode_truncated_filename() {
        let transfer = Transfer { filename: "test.txt".into(), ..Transfer::default() };
        let mut encoded = transfer.encode();
        // Truncate inside the filename.
        encoded.truncate(20);
        assert!(Transfer::decode_init(&encoded).is_none());
    }

    // ── INIT frame handling ────────────────────────────────────

    #[test]
    fn send_init_produces_frame() {
        let key = test_key();
        let mut session = AbtpSession::new(&key);
        let transfer = make_transfer();

        session.send_init(&transfer).unwrap();
        let actions = session.drain_actions();
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], Action::SendFrame(_)));
        // Session should still be Ready.
        assert_eq!(session.state(), State::Ready);
    }

    #[test]
    fn init_frame_triggers_transfer_requested() {
        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        let mut receiver = AbtpSession::new(&key);
        let transfer = make_transfer();

        // Sender sends INIT frame.
        sender.send_init(&transfer).unwrap();
        let init_actions = sender.drain_actions();
        let Action::SendFrame(init_frame) = &init_actions[0] else { panic!("expected SendFrame") };

        // Receiver processes INIT frame → TransferRequested.
        receiver.receive_frame(init_frame).unwrap();
        let rx_actions = receiver.drain_actions();
        assert_eq!(rx_actions.len(), 1);
        let requested = match &rx_actions[0] {
            Action::TransferRequested(t) => t,
            other => panic!("expected TransferRequested, got: {other:?}"),
        };
        assert_eq!(requested.transfer_type, TransferType::File);
        assert_eq!(requested.direction, Direction::Push);
        assert_eq!(requested.filename, "test.txt");
        // Receiver still Ready (hasn't called begin_receive yet).
        assert_eq!(receiver.state(), State::Ready);
    }

    #[test]
    fn end_to_end_with_init_frame() {
        use super::super::framing;

        let key = test_key();
        let mut sender = AbtpSession::new(&key);
        let mut receiver = AbtpSession::new(&key);
        let transfer = make_transfer();

        // Step 1: Sender sends INIT.
        sender.send_init(&transfer).unwrap();

        // Step 2: Sender sends data.
        sender.begin_send(transfer.clone()).unwrap();
        sender.send_data(b"mail body", true).unwrap();
        let all_actions = sender.drain_actions();

        // COBS-encode everything onto the wire.
        let mut wire = Vec::new();
        for action in &all_actions {
            if let Action::SendFrame(data) = action {
                wire.extend_from_slice(&framing::encode(data));
            }
        }

        // Step 3: Receiver processes wire data.
        let mut buf = bytes::BytesMut::from(&wire[..]);
        let mut dec = framing::frames();
        let mut payloads = Vec::new();

        while let Ok(Some(frame_data)) = tokio_util::codec::Decoder::decode(&mut dec, &mut buf) {
            receiver.receive_frame(&frame_data).unwrap();
            for action in receiver.drain_actions() {
                match action {
                    Action::TransferRequested(t) => {
                        // Accept the transfer.
                        receiver.begin_receive(t).unwrap();
                    }
                    Action::DeliverPayload(data) => {
                        payloads.push(data);
                    }
                    Action::TransferComplete { .. } => {}
                    _ => {}
                }
            }
        }

        assert_eq!(payloads.len(), 1);
        assert_eq!(payloads[0], b"mail body");
    }
}
