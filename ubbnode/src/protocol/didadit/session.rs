// SPDX-License-Identifier: ISC

//! DIDADIT session state machine.
//!
//! A [`DidaditSession`] manages the lifecycle of a DIDADIT file transfer:
//!
//! 1. **AwaitHandshake**: Exchange `\n#DIDADIT#\n` / `\n#OK#\n` text.
//! 2. **AwaitInfo** / **AwaitStart**: Negotiate file metadata and resume.
//! 3. **Transferring**: Exchange DATA blocks.
//! 4. **AwaitFinAck**: Sender waits for FINACK or REQ after sending FIN.
//! 5. **Complete** / **Failed**: Terminal states.
//!
//! The session is sans-IO: it produces [`Action`] values that the caller
//! must execute (send bytes, read/write files, etc.).

use std::collections::{BTreeMap, VecDeque};

use super::block::{self, Block, BlockType, Digest, InfoFields, StartFields};
use super::framing;
use bytes::BytesMut;

// ---------------------------------------------------------------------------
// Handshake tokens
// ---------------------------------------------------------------------------

/// Handshake initiation sent by the sender.
const HANDSHAKE_INIT: &[u8] = b"\n#DIDADIT#\n";

/// Handshake acknowledgment sent by the receiver.
const HANDSHAKE_OK: &[u8] = b"\n#OK#\n";

/// Default block size for DATA blocks.
const DEFAULT_BLOCK_SIZE: u32 = 256;

const REQ_ENTRIES: usize = u16::MAX as usize / 8;

// ---------------------------------------------------------------------------
// State, Role, Action
// ---------------------------------------------------------------------------

/// DIDADIT session state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    /// Waiting for handshake exchange.
    AwaitHandshake,
    /// Handshake complete; receiver waits for INFO block.
    AwaitInfo,
    /// INFO received; sender waits for START block from receiver.
    AwaitStart,
    /// Actively transferring DATA blocks.
    Transferring,
    /// Sender sent FIN; waiting for FINACK or REQ.
    AwaitFinAck,
    /// Transfer complete.
    Complete,
    /// Aborted or errored.
    Failed,
}

/// Whether this end is sending or receiving the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// We are sending a file to the remote.
    Sender,
    /// We are receiving a file from the remote.
    Receiver,
}

/// An action the session wants the caller to perform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    /// Send raw bytes to the remote (SLIP-encoded block or handshake text).
    Send(Vec<u8>),
    /// Deliver received file data at the given offset.
    DeliverData { offset: u32, data: Vec<u8> },
    /// Transfer complete — file fully received.
    TransferComplete { filename: String, md5: Digest },
    /// Transfer complete — file fully sent and acknowledged.
    SendComplete,
    /// Transfer failed.
    Error(String),
    /// Request file data for sending at the given offset and length.
    NeedData { offset: u32, length: u32 },
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

/// A DIDADIT file transfer session.
///
/// The session is sans-IO: feed incoming bytes via [`receive_bytes`] and
/// provide file data via [`provide_data`]. Drain actions via
/// [`drain_actions`] and execute them externally.
///
/// [`receive_bytes`]: DidaditSession::receive_bytes
/// [`provide_data`]: DidaditSession::provide_data
/// [`drain_actions`]: DidaditSession::drain_actions
#[derive(Debug)]
pub(crate) struct DidaditSession {
    state: State,
    role: Role,
    info: Option<InfoFields>,
    slip_buf: BytesMut,

    // Handshake buffering: raw text before SLIP framing begins.
    handshake_buf: Vec<u8>,

    // Sender state.
    unsent: VecDeque<(u32, u32)>,
    asked: Option<(u32, u32)>,
    block_size: u32,

    // Receiver state.
    hashed: u32,
    md5_ctx: md5::Md5,
    held: BTreeMap<u32, Vec<u8>>,

    actions: Vec<Action>,
}

impl DidaditSession {
    /// Create a new sender session.
    ///
    /// The caller should call [`on_connected`] to initiate the handshake.
    ///
    /// [`on_connected`]: DidaditSession::on_connected
    pub(crate) fn new_sender(info: InfoFields) -> Self {
        Self {
            state: State::AwaitHandshake,
            role: Role::Sender,
            info: Some(info),
            slip_buf: BytesMut::new(),
            handshake_buf: Vec::new(),
            unsent: VecDeque::new(),
            asked: None,
            block_size: DEFAULT_BLOCK_SIZE,
            hashed: 0,
            md5_ctx: <md5::Md5 as md5::Digest>::new(),
            held: BTreeMap::new(),
            actions: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_block_size(info: InfoFields, block_size: std::num::NonZeroU16) -> Self {
        Self { block_size: block_size.get().into(), ..Self::new_sender(info) }
    }

    /// Create a new receiver session.
    ///
    /// The session waits for the sender's handshake initiation.
    pub(crate) fn new_receiver() -> Self {
        Self {
            state: State::AwaitHandshake,
            role: Role::Receiver,
            info: None,
            slip_buf: BytesMut::new(),
            handshake_buf: Vec::new(),
            unsent: VecDeque::new(),
            asked: None,
            block_size: DEFAULT_BLOCK_SIZE,
            hashed: 0,
            md5_ctx: <md5::Md5 as md5::Digest>::new(),
            held: BTreeMap::new(),
            actions: Vec::new(),
        }
    }

    /// Initiate the connection.
    ///
    /// For a sender, this transmits the `\n#DIDADIT#\n` handshake.
    /// For a receiver, this is a no-op (we wait for the sender).
    pub(crate) fn on_connected(&mut self) {
        if self.role == Role::Sender {
            self.actions.push(Action::Send(HANDSHAKE_INIT.to_vec()));
        }
    }

    /// Feed raw bytes received from the transport layer.
    pub(crate) fn receive_bytes(&mut self, data: &[u8]) {
        match self.state {
            State::AwaitHandshake => self.receive_handshake(data),
            State::Complete | State::Failed => {}
            _ => self.receive_framed(data),
        }
    }

    /// Provide file data that was previously requested via [`Action::NeedData`].
    pub(crate) fn provide_data(&mut self, offset: u32, data: &[u8]) {
        if self.state != State::Transferring {
            return;
        }
        let Some((asked, length)) = self.asked.take() else { return };
        if offset != asked || u32::try_from(data.len()).ok() != Some(length) {
            self.state = State::Failed;
            self.actions.push(Action::Error(format!(
                "{} bytes at {offset} given for the {length} asked at {asked}",
                data.len()
            )));
            return;
        }
        let data_block = block::encode_data(offset, data);
        self.send_block(&data_block);
        self.send_next();
    }

    /// Current session state.
    #[cfg(test)]
    pub(crate) fn state(&self) -> State {
        self.state
    }

    /// Drain pending actions for the caller to execute.
    pub(crate) fn drain_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    pub(crate) fn unread(&mut self) -> BytesMut {
        std::mem::take(&mut self.slip_buf)
    }

    // -----------------------------------------------------------------------
    // Handshake
    // -----------------------------------------------------------------------

    fn receive_handshake(&mut self, data: &[u8]) {
        self.handshake_buf.extend_from_slice(data);

        match self.role {
            Role::Sender => {
                // Sender waits for `\n#OK#\n` from receiver.
                if let Some(_pos) = find_subsequence(&self.handshake_buf, HANDSHAKE_OK) {
                    self.handshake_buf.clear();
                    // Send INFO block.
                    if let Some(ref info) = self.info {
                        let info_block = block::encode_info(info);
                        self.send_block(&info_block);
                        self.state = State::AwaitStart;
                    }
                }
            }
            Role::Receiver => {
                // Receiver waits for `\n#DIDADIT#\n` from sender.
                if let Some(_pos) = find_subsequence(&self.handshake_buf, HANDSHAKE_INIT) {
                    self.handshake_buf.clear();
                    self.actions.push(Action::Send(HANDSHAKE_OK.to_vec()));
                    self.state = State::AwaitInfo;
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Framed data processing
    // -----------------------------------------------------------------------

    fn receive_framed(&mut self, data: &[u8]) {
        self.slip_buf.extend_from_slice(data);
        let mut dec = framing::frames();
        let mut frames = Vec::new();
        while let Ok(Some(frame)) = tokio_util::codec::Decoder::decode(&mut dec, &mut self.slip_buf)
        {
            frames.push(frame);
        }
        for frame_data in frames {
            self.receive_frame(&frame_data);
        }
    }

    fn receive_frame(&mut self, frame_data: &[u8]) {
        match Block::decode(frame_data) {
            Ok(block) => self.process_block(&block),
            Err(block::BlockError::CrcMismatch { .. })
                if self.role == Role::Receiver && self.state == State::Transferring =>
            {
                if frame_data.first().and_then(|&b| BlockType::try_from(b).ok())
                    == Some(BlockType::Fin)
                {
                    self.ask_for_missing(self.info.as_ref().map_or(0, |info| info.file_size));
                }
            }
            Err(e) => {
                self.actions.push(Action::Error(format!("block decode error: {e}")));
            }
        }
    }

    fn process_block(&mut self, block: &Block) {
        // Handle ABORT in any state.
        if block.block_type == BlockType::Abort {
            self.state = State::Failed;
            self.actions.push(Action::Error("remote aborted transfer".into()));
            return;
        }

        // Handle ERR in any state.
        if block.block_type == BlockType::Err {
            let msg = block::decode_err(&block.payload);
            self.state = State::Failed;
            self.actions.push(Action::Error(format!("remote error: {msg}")));
            return;
        }

        match self.state {
            State::AwaitInfo => self.process_await_info(block),
            State::AwaitStart => self.process_await_start(block),
            State::Transferring => self.process_transferring(block),
            State::AwaitFinAck => self.process_await_fin_ack(block),
            _ => {}
        }
    }

    // -- Receiver: AwaitInfo --

    fn process_await_info(&mut self, block: &Block) {
        if block.block_type != BlockType::Info {
            return;
        }
        match block::decode_info(&block.payload) {
            Ok(info) => {
                self.info = Some(info);
                // Send START with offset=0 (no resume support yet).
                let start = block::encode_start(&StartFields { offset: 0, part_md5: None });
                self.send_block(&start);
                self.state = State::Transferring;
            }
            Err(e) => {
                let err = block::encode_err(&format!("bad INFO: {e}"));
                self.send_block(&err);
                self.state = State::Failed;
                self.actions.push(Action::Error(format!("bad INFO block: {e}")));
            }
        }
    }

    // -- Sender: AwaitStart --

    fn process_await_start(&mut self, block: &Block) {
        if block.block_type != BlockType::Start {
            return;
        }
        match block::decode_start(&block.payload) {
            Ok(start) => {
                let announced = self.info.as_ref().map_or(0, |info| info.file_size);
                if start.offset > announced {
                    self.refuse(format!(
                        "START at {} is past the {announced} bytes announced",
                        start.offset
                    ));
                    return;
                }
                self.unsent = [(start.offset, announced - start.offset)]
                    .into_iter()
                    .filter(|&(_, length)| length > 0)
                    .collect();
                self.state = State::Transferring;
                self.send_next();
            }
            Err(e) => {
                let err = block::encode_err(&format!("bad START: {e}"));
                self.send_block(&err);
                self.state = State::Failed;
                self.actions.push(Action::Error(format!("bad START block: {e}")));
            }
        }
    }

    // -- Transferring --

    fn process_transferring(&mut self, block: &Block) {
        match self.role {
            Role::Receiver => self.receive_data_block(block),
            Role::Sender => {
                // Sender might receive an ABORT or ERR (handled above).
            }
        }
    }

    fn receive_data_block(&mut self, block: &Block) {
        match block.block_type {
            BlockType::Data => {
                let (offset, data) = match block::decode_data(&block.payload) {
                    Ok(result) => result,
                    Err(e) => {
                        self.actions.push(Action::Error(format!("bad DATA block: {e}")));
                        return;
                    }
                };
                let announced = self.info.as_ref().map_or(0, |info| info.file_size);
                let Some(end) = reach(offset, data.len(), announced) else {
                    self.actions.push(Action::Error(format!(
                        "DATA at {offset} for {} bytes is past the {announced} bytes announced",
                        data.len()
                    )));
                    return;
                };
                self.accept(offset, end, data);
            }
            BlockType::Fin => {
                // Sender says all data sent. Check completeness.
                // Clone fields from `self.info` upfront to avoid
                // holding an immutable borrow across mutable calls.
                let fin_info =
                    self.info.as_ref().map(|i| (i.file_size, i.filename.clone(), i.file_md5));
                if let Some((file_size, filename, expected_md5)) = fin_info {
                    if self.hashed == file_size {
                        let md5_digest = Digest::finish(self.md5_ctx.clone());
                        if md5_digest == expected_md5 {
                            self.send_block(&block::encode_fin_ack());
                            self.state = State::Complete;
                            self.actions
                                .push(Action::TransferComplete { filename, md5: md5_digest });
                        } else {
                            self.refuse(format!(
                                "MD5 mismatch: expected {expected_md5}, got {md5_digest}"
                            ));
                        }
                    } else {
                        self.ask_for_missing(file_size);
                    }
                }
            }
            _ => {}
        }
    }

    // -- Sender: AwaitFinAck --

    fn process_await_fin_ack(&mut self, block: &Block) {
        match block.block_type {
            BlockType::FinAck => {
                self.state = State::Complete;
                self.actions.push(Action::SendComplete);
            }
            BlockType::Req => {
                // Retransmit requested blocks.
                if let Ok(entries) = block::decode_req(&block.payload) {
                    let announced = self.info.as_ref().map_or(0, |info| info.file_size);
                    for &(offset, length) in &entries {
                        if reach(offset, length, announced).is_none() {
                            self.actions.push(Action::Error(format!(
                                "REQ at {offset} for {length} bytes is past the {announced} bytes announced"
                            )));
                            return;
                        }
                    }
                    self.unsent = entries.into_iter().filter(|&(_, length)| length > 0).collect();
                    self.state = State::Transferring;
                    self.send_next();
                }
            }
            _ => {}
        }
    }

    // -----------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------

    fn ask_for_missing(&mut self, file_size: u32) {
        let req = block::encode_req(&self.missing(file_size));
        self.send_block(&req);
    }

    fn refuse(&mut self, why: String) {
        self.send_block(&block::encode_err(&why));
        self.state = State::Failed;
        self.actions.push(Action::Error(why));
    }

    fn send_block(&mut self, block: &Block) {
        let wire = block.encode();
        let framed = framing::encode(&wire);
        self.actions.push(Action::Send(framed));
    }

    fn send_next(&mut self) {
        let Some((offset, length)) = self.unsent.pop_front() else {
            self.send_block(&block::encode_fin());
            self.state = State::AwaitFinAck;
            return;
        };
        let taken = length.min(self.block_size);
        if taken < length {
            self.unsent.push_front((offset + taken, length - taken));
        }
        self.asked = Some((offset, taken));
        self.actions.push(Action::NeedData { offset, length: taken });
    }

    fn accept(&mut self, offset: u32, end: u32, data: Vec<u8>) {
        if end <= self.hashed {
            return;
        }
        if offset > self.hashed {
            let held = self.held.entry(offset).or_default();
            if data.len() > held.len() {
                *held = data;
            }
            return;
        }
        self.extend(&data[(self.hashed - offset) as usize..]);
        while let Some(entry) = self.held.first_entry() {
            if *entry.key() > self.hashed {
                break;
            }
            let (offset, data) = entry.remove_entry();
            if let Some(fresh) = data.get((self.hashed - offset) as usize..) {
                self.extend(fresh);
            }
        }
    }

    fn extend(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        <md5::Md5 as md5::Digest>::update(&mut self.md5_ctx, data);
        let offset = self.hashed;
        self.hashed += u32::try_from(data.len()).expect("the data ends within the announced size");
        self.actions.push(Action::DeliverData { offset, data: data.to_vec() });
    }

    fn missing(&self, file_size: u32) -> Vec<(u32, u32)> {
        let mut gaps = Vec::new();
        let mut at = self.hashed;
        for (&offset, data) in &self.held {
            if offset > at {
                gaps.push((at, offset - at));
            }
            at = at.max(offset + u32::try_from(data.len()).unwrap_or(u32::MAX));
        }
        if at < file_size {
            gaps.push((at, file_size - at));
        }
        gaps.truncate(REQ_ENTRIES);
        gaps
    }
}

fn reach(offset: u32, len: impl TryInto<u32>, limit: u32) -> Option<u32> {
    len.try_into().ok().and_then(|len| offset.checked_add(len)).filter(|&end| end <= limit)
}

/// Find the first occurrence of `needle` in `haystack`.
fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod model;

#[cfg(test)]
mod tests {
    use super::*;

    fn test_info() -> InfoFields {
        InfoFields {
            filename: "test.bin".into(),
            file_size: 10,
            file_md5: Digest::of(b"0123456789"),
            file_date: None,
            protocol_version: 1,
        }
    }

    /// Extract all Send actions, concatenated.
    fn collect_sends(actions: &[Action]) -> Vec<u8> {
        let mut out = Vec::new();
        for a in actions {
            if let Action::Send(data) = a {
                out.extend_from_slice(data);
            }
        }
        out
    }

    /// Transfer pending Send actions from `from` into `to` as raw bytes.
    ///
    /// Drains `from`'s actions but does NOT drain `to`'s — the caller
    /// can inspect `to`'s state and drain its actions separately.
    fn step(from: &mut DidaditSession, to: &mut DidaditSession) {
        let actions = from.drain_actions();
        let bytes = collect_sends(&actions);
        if !bytes.is_empty() {
            to.receive_bytes(&bytes);
        }
    }

    /// Run handshake + metadata exchange to bring both sessions
    /// to the Transferring state.
    fn run_to_transferring(sender: &mut DidaditSession, receiver: &mut DidaditSession) {
        sender.on_connected();
        step(sender, receiver); // Handshake init → receiver.
        step(receiver, sender); // OK → sender; sender queues INFO.
        step(sender, receiver); // INFO → receiver; receiver queues START.
        step(receiver, sender); // START → sender; sender queues NeedData.
        assert_eq!(sender.state(), State::Transferring);
        assert_eq!(receiver.state(), State::Transferring);
    }

    // -- Handshake tests --

    #[test]
    fn sender_sends_handshake_on_connect() {
        let mut sender = DidaditSession::new_sender(test_info());
        sender.on_connected();
        let actions = sender.drain_actions();
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], Action::Send(data) if data == HANDSHAKE_INIT));
    }

    #[test]
    fn receiver_responds_to_handshake() {
        let mut receiver = DidaditSession::new_receiver();
        receiver.on_connected();
        assert!(receiver.drain_actions().is_empty());

        receiver.receive_bytes(HANDSHAKE_INIT);
        let actions = receiver.drain_actions();
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], Action::Send(data) if data == HANDSHAKE_OK));
        assert_eq!(receiver.state(), State::AwaitInfo);
    }

    #[test]
    fn handshake_split_across_feeds() {
        let mut receiver = DidaditSession::new_receiver();
        let mid = HANDSHAKE_INIT.len() / 2;
        receiver.receive_bytes(&HANDSHAKE_INIT[..mid]);
        assert!(receiver.drain_actions().is_empty());
        assert_eq!(receiver.state(), State::AwaitHandshake);

        receiver.receive_bytes(&HANDSHAKE_INIT[mid..]);
        let actions = receiver.drain_actions();
        assert_eq!(actions.len(), 1);
        assert_eq!(receiver.state(), State::AwaitInfo);
    }

    #[test]
    fn an_info_block_that_will_not_parse_is_refused_with_an_err() {
        let mut receiver = DidaditSession::new_receiver();
        receiver.receive_bytes(HANDSHAKE_INIT);
        receiver.drain_actions();
        let info = Block { block_type: BlockType::Info, payload: b"FILENAME=x\r".to_vec() };
        receiver.receive_bytes(&framing::encode(&info.encode()));
        assert_eq!(
            receiver.drain_actions(),
            vec![
                Action::Send(framing::encode(
                    &block::encode_err("bad INFO: missing required field: FILESIZE").encode()
                )),
                Action::Error("bad INFO block: missing required field: FILESIZE".to_owned()),
            ]
        );
        assert_eq!(receiver.state(), State::Failed);
    }

    #[test]
    fn a_start_block_that_will_not_parse_is_refused_with_an_err() {
        let mut sender = DidaditSession::new_sender(test_info());
        sender.on_connected();
        sender.receive_bytes(HANDSHAKE_OK);
        sender.drain_actions();
        assert_eq!(sender.state(), State::AwaitStart);
        let start = Block { block_type: BlockType::Start, payload: b"OFFSET=x\r".to_vec() };
        sender.receive_bytes(&framing::encode(&start.encode()));
        assert_eq!(
            sender.drain_actions(),
            vec![
                Action::Send(framing::encode(
                    &block::encode_err("bad START: invalid value for field: OFFSET").encode()
                )),
                Action::Error("bad START block: invalid value for field: OFFSET".to_owned()),
            ]
        );
        assert_eq!(sender.state(), State::Failed);
    }

    // -- Full transfer: small file --

    #[test]
    fn full_transfer_small_file() {
        let file_data = b"0123456789";
        let info = test_info();
        let mut sender = DidaditSession::new_sender(info);
        let mut receiver = DidaditSession::new_receiver();

        run_to_transferring(&mut sender, &mut receiver);

        let actions = sender.drain_actions();
        let need_data = actions.iter().find(|a| matches!(a, Action::NeedData { .. })).unwrap();
        if let Action::NeedData { offset, length } = need_data {
            assert_eq!(*offset, 0);
            assert_eq!(*length, 10);
        }

        // Provide data and finish.
        sender.provide_data(0, file_data);
        assert_eq!(sender.state(), State::AwaitFinAck);

        // Relay DATA + FIN → receiver.
        step(&mut sender, &mut receiver);
        assert_eq!(receiver.state(), State::Complete);
        let rx_actions = receiver.drain_actions();
        assert!(rx_actions.iter().any(|a| matches!(a, Action::TransferComplete { .. })));

        // Manually relay the FINACK bytes to sender (they were
        // in the drained rx_actions).
        let finack_bytes = collect_sends(&rx_actions);
        sender.receive_bytes(&finack_bytes);
        assert_eq!(sender.state(), State::Complete);
        let actions = sender.drain_actions();
        assert!(actions.iter().any(|a| matches!(a, Action::SendComplete)));
    }

    // -- Abort --

    #[test]
    fn sender_abort_mid_transfer() {
        let mut sender = DidaditSession::new_sender(test_info());
        let mut receiver = DidaditSession::new_receiver();

        run_to_transferring(&mut sender, &mut receiver);
        sender.drain_actions(); // Discard NeedData.

        // Inject an ABORT block into receiver.
        let abort = block::Block { block_type: block::BlockType::Abort, payload: Vec::new() };
        let wire = abort.encode();
        let framed = framing::encode(&wire);
        receiver.receive_bytes(&framed);

        let actions = receiver.drain_actions();
        assert_eq!(receiver.state(), State::Failed);
        assert!(actions.iter().any(|a| matches!(a, Action::Error(_))));
    }

    #[test]
    fn data_beyond_the_announced_size_is_refused_not_stored() {
        let mut sender = DidaditSession::new_sender(test_info());
        let mut receiver = DidaditSession::new_receiver();
        run_to_transferring(&mut sender, &mut receiver);
        receiver.drain_actions();

        let wire = block::encode_data(4000, b"xx").encode();
        receiver.receive_bytes(&framing::encode(&wire));
        let actions = receiver.drain_actions();
        assert!(!actions.iter().any(|a| matches!(a, Action::DeliverData { .. })), "{actions:?}");
        assert!(
            actions.iter().any(|a| matches!(a, Action::Error(e) if e == "DATA at 4000 for 2 bytes is past the 10 bytes announced")),
            "{actions:?}"
        );
    }

    #[test]
    fn a_retransmit_request_past_the_announced_size_is_refused() {
        let mut sender = DidaditSession::new_sender(test_info());
        let mut receiver = DidaditSession::new_receiver();
        run_to_transferring(&mut sender, &mut receiver);
        sender.drain_actions();
        sender.provide_data(0, b"0123456789");
        assert_eq!(sender.state(), State::AwaitFinAck);
        sender.drain_actions();

        let wire = block::encode_req(&[(4000, 2)]).encode();
        sender.receive_bytes(&framing::encode(&wire));
        let actions = sender.drain_actions();
        assert!(!actions.iter().any(|a| matches!(a, Action::NeedData { .. })), "{actions:?}");
        assert!(
            actions.iter().any(|a| matches!(a, Action::Error(e) if e == "REQ at 4000 for 2 bytes is past the 10 bytes announced")),
            "{actions:?}"
        );
    }

    // -- Error block --

    #[test]
    fn receiver_rejects_with_err_block() {
        let mut sender = DidaditSession::new_sender(test_info());
        let mut receiver = DidaditSession::new_receiver();

        // Handshake + sender sends INFO.
        sender.on_connected();
        step(&mut sender, &mut receiver);
        step(&mut receiver, &mut sender);
        // Sender is now AwaitStart.
        assert_eq!(sender.state(), State::AwaitStart);

        // Inject an ERR block as if receiver rejected.
        let err = block::encode_err("file rejected");
        let wire = err.encode();
        let framed = framing::encode(&wire);
        sender.receive_bytes(&framed);

        let actions = sender.drain_actions();
        assert_eq!(sender.state(), State::Failed);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::Error(msg) if msg == "remote error: file rejected")),
            "{actions:?}"
        );
    }

    // -- MD5 mismatch --

    #[test]
    fn md5_mismatch_is_refused_with_an_err_block() {
        let mut info = test_info();
        info.file_md5 = "0000000000000000000000000000dead".parse().unwrap();

        let mut sender = DidaditSession::new_sender(info);
        let mut receiver = DidaditSession::new_receiver();

        run_to_transferring(&mut sender, &mut receiver);
        sender.drain_actions(); // Discard NeedData.
        receiver.drain_actions();

        sender.provide_data(0, b"0123456789");

        step(&mut sender, &mut receiver);
        let mismatch = "MD5 mismatch: expected 0000000000000000000000000000dead, \
                        got 781e5e245d69b566979b86e28d23f2c7";
        let rx_actions = receiver.drain_actions();
        assert_eq!(receiver.state(), State::Failed);
        assert_eq!(
            rx_actions,
            vec![
                Action::DeliverData { offset: 0, data: b"0123456789".to_vec() },
                Action::Send(framing::encode(&block::encode_err(mismatch).encode())),
                Action::Error(mismatch.into()),
            ]
        );

        sender.receive_bytes(&collect_sends(&rx_actions));
        assert_eq!(sender.state(), State::Failed);
        assert_eq!(
            sender.drain_actions(),
            vec![Action::Error(format!("remote error: {mismatch}"))]
        );
    }

    // -- State transitions --

    #[test]
    fn sender_state_transitions() {
        let mut sender = DidaditSession::new_sender(test_info());
        assert_eq!(sender.state(), State::AwaitHandshake);

        sender.on_connected();
        assert_eq!(sender.state(), State::AwaitHandshake);

        sender.receive_bytes(HANDSHAKE_OK);
        assert_eq!(sender.state(), State::AwaitStart);
    }

    #[test]
    fn receiver_state_transitions() {
        let mut receiver = DidaditSession::new_receiver();
        assert_eq!(receiver.state(), State::AwaitHandshake);

        receiver.receive_bytes(HANDSHAKE_INIT);
        assert_eq!(receiver.state(), State::AwaitInfo);
    }

    // -- Resume with offset --

    #[test]
    fn resume_transfer_with_offset() {
        let file_data = b"0123456789";
        let info = InfoFields {
            filename: "test.bin".into(),
            file_size: 10,
            file_md5: Digest::of(file_data),
            file_date: None,
            protocol_version: 1,
        };

        let mut sender = DidaditSession::new_sender(info);
        let mut receiver = DidaditSession::new_receiver();

        // Handshake.
        sender.on_connected();
        step(&mut sender, &mut receiver);
        step(&mut receiver, &mut sender);
        // Sender is AwaitStart, has INFO queued.
        assert_eq!(sender.state(), State::AwaitStart);
        sender.drain_actions(); // Discard the INFO Send action.

        // Manually send a START with offset=5 to simulate resume.
        let custom_start = block::encode_start(&StartFields { offset: 5, part_md5: None });
        let wire = custom_start.encode();
        let framed = framing::encode(&wire);
        sender.receive_bytes(&framed);

        let actions = sender.drain_actions();
        assert_eq!(sender.state(), State::Transferring);
        let need = actions.iter().find(|a| matches!(a, Action::NeedData { .. })).unwrap();
        if let Action::NeedData { offset, length } = need {
            assert_eq!(*offset, 5);
            assert_eq!(*length, 5);
        }
    }

    // -- Selective retransmit --

    #[test]
    fn a_lost_block_is_asked_for_again_and_only_it() {
        let file_data = b"0123456789";
        let info = InfoFields::for_body("test.bin".into(), file_data, None).unwrap();
        let mut sender =
            DidaditSession::with_block_size(info, std::num::NonZeroU16::new(5).unwrap());
        let mut receiver = DidaditSession::new_receiver();
        run_to_transferring(&mut sender, &mut receiver);
        assert_eq!(sender.drain_actions(), vec![Action::NeedData { offset: 0, length: 5 }]);

        sender.provide_data(0, &file_data[..5]);
        let lost = sender.drain_actions();
        assert_eq!(lost[1], Action::NeedData { offset: 5, length: 5 });
        sender.provide_data(5, &file_data[5..]);
        step(&mut sender, &mut receiver);
        assert_eq!(
            receiver.drain_actions(),
            vec![Action::Send(framing::encode(&block::encode_req(&[(0, 5)]).encode()))]
        );

        sender.receive_bytes(&framing::encode(&block::encode_req(&[(0, 5)]).encode()));
        assert_eq!(sender.drain_actions(), vec![Action::NeedData { offset: 0, length: 5 }]);
        sender.provide_data(0, &file_data[..5]);
        step(&mut sender, &mut receiver);
        assert_eq!(
            receiver.drain_actions(),
            vec![
                Action::DeliverData { offset: 0, data: b"01234".to_vec() },
                Action::DeliverData { offset: 5, data: b"56789".to_vec() },
                Action::Send(framing::encode(&block::encode_fin_ack().encode())),
                Action::TransferComplete {
                    filename: "test.bin".into(),
                    md5: Digest::of(file_data)
                },
            ]
        );
        assert_eq!(receiver.state(), State::Complete);
    }

    fn corrupt(block: &Block) -> Vec<u8> {
        let mut wire = block.encode();
        wire[3] ^= 0x01;
        framing::encode(&wire)
    }

    fn req(entries: &[(u32, u32)]) -> Action {
        Action::Send(framing::encode(&block::encode_req(entries).encode()))
    }

    #[test]
    fn a_data_block_that_fails_its_crc_is_dropped_and_asked_for_when_the_fin_comes() {
        let file_data = b"0123456789";
        let info = InfoFields::for_body("test.bin".into(), file_data, None).unwrap();
        let mut sender =
            DidaditSession::with_block_size(info, std::num::NonZeroU16::new(5).unwrap());
        let mut receiver = DidaditSession::new_receiver();
        run_to_transferring(&mut sender, &mut receiver);
        sender.drain_actions();

        receiver.receive_bytes(&corrupt(&block::encode_data(0, &file_data[..5])));
        assert_eq!(receiver.drain_actions(), vec![]);
        assert_eq!(receiver.state(), State::Transferring);

        sender.provide_data(0, &file_data[..5]);
        sender.drain_actions();
        sender.provide_data(5, &file_data[5..]);
        step(&mut sender, &mut receiver);
        assert_eq!(receiver.drain_actions(), vec![req(&[(0, 5)])]);
    }

    fn settle(
        sender: &mut DidaditSession,
        receiver: &mut DidaditSession,
        file: &[u8],
    ) -> Vec<Action> {
        let mut heard = Vec::new();
        loop {
            let mut to_rx = Vec::new();
            let mut provided = false;
            for action in sender.drain_actions() {
                match action {
                    Action::Send(bytes) => to_rx.extend_from_slice(&bytes),
                    Action::NeedData { offset, length } => {
                        let at = offset as usize;
                        sender.provide_data(offset, &file[at..at + length as usize]);
                        provided = true;
                    }
                    other => heard.push(other),
                }
            }
            let mut to_tx = Vec::new();
            for action in receiver.drain_actions() {
                match action {
                    Action::Send(bytes) => to_tx.extend_from_slice(&bytes),
                    other => heard.push(other),
                }
            }
            if to_rx.is_empty() && to_tx.is_empty() && !provided {
                return heard;
            }
            receiver.receive_bytes(&to_rx);
            sender.receive_bytes(&to_tx);
        }
    }

    #[test]
    fn a_data_block_that_fails_its_crc_is_sent_again_and_the_transfer_completes() {
        let file_data = b"0123456789";
        let info = InfoFields::for_body("test.bin".into(), file_data, None).unwrap();
        let mut sender =
            DidaditSession::with_block_size(info, std::num::NonZeroU16::new(5).unwrap());
        let mut receiver = DidaditSession::new_receiver();
        run_to_transferring(&mut sender, &mut receiver);
        sender.drain_actions();

        sender.provide_data(0, &file_data[..5]);
        sender.drain_actions();
        receiver.receive_bytes(&corrupt(&block::encode_data(0, &file_data[..5])));
        sender.provide_data(5, &file_data[5..]);

        let heard = settle(&mut sender, &mut receiver, file_data);
        assert!(heard.iter().all(|a| !matches!(a, Action::Error(_))), "{heard:?}");
        assert!(heard.contains(&Action::TransferComplete {
            filename: "test.bin".into(),
            md5: Digest::of(file_data)
        }));
        assert!(heard.contains(&Action::SendComplete));
        assert_eq!((sender.state(), receiver.state()), (State::Complete, State::Complete));
    }

    #[test]
    fn a_fin_that_fails_its_crc_is_answered_with_what_is_missing_and_the_sender_ends_again() {
        let file_data = b"0123456789";
        let info = InfoFields::for_body("test.bin".into(), file_data, None).unwrap();
        let mut sender = DidaditSession::new_sender(info);
        let mut receiver = DidaditSession::new_receiver();
        run_to_transferring(&mut sender, &mut receiver);
        sender.drain_actions();
        sender.provide_data(0, file_data);
        let sent = sender.drain_actions();
        assert_eq!(sender.state(), State::AwaitFinAck);
        let Action::Send(data) = &sent[0] else { panic!("{sent:?}") };
        receiver.receive_bytes(data);
        receiver.receive_bytes(&corrupt(&block::encode_fin()));
        let heard = receiver.drain_actions();
        assert_eq!(heard.last(), Some(&req(&[])));
        assert_eq!(receiver.state(), State::Transferring);

        sender.receive_bytes(&collect_sends(&heard));
        step(&mut sender, &mut receiver);
        assert_eq!(receiver.state(), State::Complete);
        step(&mut receiver, &mut sender);
        assert_eq!(sender.drain_actions(), vec![Action::SendComplete]);
    }

    // -- End-to-end with SLIP framing --

    #[test]
    fn end_to_end_with_slip_framing() {
        let file_data = b"Hello DIDADIT!";
        let info = InfoFields {
            filename: "hello.txt".into(),
            file_size: u32::try_from(file_data.len()).unwrap(),
            file_md5: Digest::of(file_data),
            file_date: Some(1700000000),
            protocol_version: 1,
        };

        let mut sender = DidaditSession::new_sender(info);
        let mut receiver = DidaditSession::new_receiver();

        run_to_transferring(&mut sender, &mut receiver);
        sender.drain_actions(); // Discard NeedData.

        sender.provide_data(0, file_data);

        step(&mut sender, &mut receiver);

        let rx_actions = receiver.drain_actions();
        let delivered: Vec<u8> = rx_actions
            .iter()
            .filter_map(|a| match a {
                Action::DeliverData { data, .. } => Some(data.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(delivered, file_data);

        assert!(rx_actions.iter().any(|a| matches!(a, Action::TransferComplete { .. })));

        // Manually relay FINACK to sender.
        let finack_bytes = collect_sends(&rx_actions);
        sender.receive_bytes(&finack_bytes);
        let actions = sender.drain_actions();
        assert!(actions.iter().any(|a| matches!(a, Action::SendComplete)));
    }
}
