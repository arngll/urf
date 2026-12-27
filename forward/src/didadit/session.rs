// SPDX-License-Identifier: ISC

//! DIDADIT session state machine.
//!
//! A [`DidaditSession`] manages the lifecycle of a DIDADIT file transfer:
//!
//! 1. **AwaitHandshake**: Exchange `\n#DIDADIT#\n` / `\n#OK#\n` text.
//! 2. **AwaitInfo** / **AwaitStart**: Negotiate file metadata and resume.
//! 3. **Sending** / **Transferring**: Exchange DATA blocks.
//! 4. **AwaitFinAck**: Sender waits for FINACK or REQ after sending FIN.
//! 5. **Complete** / **Failed**: Terminal states.
//!
//! The session is sans-IO: it produces [`Action`] values that the caller
//! must execute (send bytes, read/write files, etc.).

use std::collections::{BTreeMap, VecDeque};

use super::block::{self, Block, BlockType, Digest, InfoFields, StartFields};
use bstr::BString;
use bytes::BytesMut;
use urf_mail::octets;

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
// Phase, Role, Action
// ---------------------------------------------------------------------------

/// DIDADIT session state.
#[derive(Debug)]
#[cfg_attr(
    test,
    derive(strum::EnumDiscriminants),
    strum_discriminants(name(State), vis(pub(crate)))
)]
enum Phase {
    /// Waiting for handshake exchange.
    AwaitHandshake(Role),
    /// Handshake complete; receiver waits for INFO block.
    AwaitInfo {
        largest: usize,
    },
    /// INFO sent; sender waits for START block from receiver.
    AwaitStart(Outgoing),
    Sending(Outgoing),
    /// Actively transferring DATA blocks.
    Transferring(Incoming),
    /// Sender sent FIN; waiting for FINACK or REQ.
    AwaitFinAck(Outgoing),
    Storing,
    /// Transfer complete.
    Complete,
    /// Aborted or errored.
    Failed,
}

impl Phase {
    fn reads_blocks(&self) -> bool {
        match self {
            Self::AwaitInfo { .. }
            | Self::AwaitStart(_)
            | Self::Sending(_)
            | Self::Transferring(_)
            | Self::AwaitFinAck(_) => true,
            Self::AwaitHandshake(_) | Self::Storing | Self::Complete | Self::Failed => false,
        }
    }
}

/// Whether this end is sending or receiving the file.
#[derive(Debug)]
enum Role {
    /// We are sending a file to the remote.
    Sender(Outgoing),
    /// We are receiving a file from the remote.
    Receiver { largest: usize },
}

#[derive(Debug)]
struct Outgoing {
    info: InfoFields,
    body: Vec<u8>,
    block_size: u32,
    unsent: VecDeque<(u32, u32)>,
}

#[derive(Debug)]
struct Incoming {
    info: InfoFields,
    received: Vec<u8>,
    md5_ctx: md5::Md5,
    held: BTreeMap<u32, Vec<u8>>,
}

/// An action the session wants the caller to perform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Send raw bytes to the remote (SLIP-encoded block or handshake text).
    Send(Vec<u8>),
    Store {
        filename: BString,
        body: Vec<u8>,
    },
    /// Transfer complete.
    Complete,
    /// Transfer failed.
    Error(BString),
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

/// A DIDADIT file transfer session.
///
/// The session is sans-IO: feed incoming bytes via [`receive_bytes`].
/// Drain actions via [`drain_actions`] and execute them externally.
///
/// [`receive_bytes`]: DidaditSession::receive_bytes
/// [`drain_actions`]: DidaditSession::drain_actions
#[derive(Debug)]
pub struct DidaditSession {
    phase: Phase,
    slip_buf: BytesMut,

    // Handshake buffering: raw text before SLIP framing begins.
    handshake_buf: Vec<u8>,

    actions: Vec<Action>,
}

impl DidaditSession {
    /// Create a new sender session.
    ///
    /// The caller should call [`on_connected`] to initiate the handshake.
    ///
    /// [`on_connected`]: DidaditSession::on_connected
    pub fn new_sender(info: InfoFields, body: Vec<u8>) -> Self {
        Self::new(Role::Sender(Outgoing::new(info, body, DEFAULT_BLOCK_SIZE)))
    }

    #[cfg(test)]
    pub(crate) fn with_block_size(
        info: InfoFields,
        body: Vec<u8>,
        block_size: std::num::NonZeroU16,
    ) -> Self {
        Self::new(Role::Sender(Outgoing::new(info, body, block_size.get().into())))
    }

    /// Create a new receiver session.
    ///
    /// The session waits for the sender's handshake initiation.
    pub fn new_receiver(largest: usize) -> Self {
        Self::new(Role::Receiver { largest })
    }

    fn new(role: Role) -> Self {
        Self {
            phase: Phase::AwaitHandshake(role),
            slip_buf: BytesMut::new(),
            handshake_buf: Vec::new(),
            actions: Vec::new(),
        }
    }

    /// Initiate the connection.
    ///
    /// For a sender, this transmits the `\n#DIDADIT#\n` handshake.
    /// For a receiver, this is a no-op (we wait for the sender).
    pub fn on_connected(&mut self) {
        if let Phase::AwaitHandshake(Role::Sender(_)) = self.phase {
            self.actions.push(Action::Send(HANDSHAKE_INIT.to_vec()));
        }
    }

    /// Feed raw bytes received from the transport layer.
    pub fn receive_bytes(&mut self, data: &[u8]) {
        self.phase = match std::mem::replace(&mut self.phase, Phase::Failed) {
            Phase::AwaitHandshake(role) => self.receive_handshake(role, data),
            phase if phase.reads_blocks() => self.receive_framed(phase, data),
            phase => phase,
        };
    }

    pub fn stored(&mut self) {
        if let Phase::Storing = self.phase {
            self.send_block(&block::encode_fin_ack());
            self.actions.push(Action::Complete);
            self.phase = Phase::Complete;
        }
    }

    pub fn not_stored(&mut self, why: &str) {
        if let Phase::Storing = self.phase {
            self.phase = self.refuse(why.to_owned());
        }
    }

    /// Current session state.
    #[cfg(test)]
    pub(crate) fn state(&self) -> State {
        State::from(&self.phase)
    }

    /// Drain pending actions for the caller to execute.
    pub fn drain_actions(&mut self) -> Vec<Action> {
        if self.actions.is_empty() {
            self.phase = match std::mem::replace(&mut self.phase, Phase::Failed) {
                Phase::Sending(file) => self.send_next(file),
                phase => phase,
            };
        }
        std::mem::take(&mut self.actions)
    }

    pub(crate) fn unread(&mut self) -> BytesMut {
        std::mem::take(&mut self.slip_buf)
    }

    // -----------------------------------------------------------------------
    // Handshake
    // -----------------------------------------------------------------------

    fn receive_handshake(&mut self, role: Role, data: &[u8]) -> Phase {
        self.handshake_buf.extend_from_slice(data);

        let token = match role {
            // Sender waits for `\n#OK#\n` from receiver.
            Role::Sender(_) => HANDSHAKE_OK,
            // Receiver waits for `\n#DIDADIT#\n` from sender.
            Role::Receiver { .. } => HANDSHAKE_INIT,
        };
        if find_subsequence(&self.handshake_buf, token).is_none() {
            let passed = self.handshake_buf.len().saturating_sub(token.len() - 1);
            self.handshake_buf.drain(..passed);
            return Phase::AwaitHandshake(role);
        }
        self.handshake_buf.clear();
        match role {
            Role::Sender(file) => {
                // Send INFO block.
                self.send_block(&block::encode_info(&file.info));
                Phase::AwaitStart(file)
            }
            Role::Receiver { largest } => {
                self.actions.push(Action::Send(HANDSHAKE_OK.to_vec()));
                Phase::AwaitInfo { largest }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Framed data processing
    // -----------------------------------------------------------------------

    fn receive_framed(&mut self, mut phase: Phase, data: &[u8]) -> Phase {
        self.slip_buf.extend_from_slice(data);
        let longest = urf::kiss::longest_escaped(block::LONGEST);
        let mut dec = urf::kiss::Delimited::new(urf::kiss::FEND, longest, |raw| {
            Ok::<_, std::convert::Infallible>(urf::kiss::unescaped(raw))
        });
        while phase.reads_blocks() {
            match tokio_util::codec::Decoder::decode(&mut dec, &mut self.slip_buf) {
                Ok(Some(frame)) => phase = self.receive_frame(phase, &frame),
                Ok(None) => break,
                Err(e) => return self.refuse(e.to_string()),
            }
        }
        phase
    }

    fn receive_frame(&mut self, phase: Phase, frame_data: &[u8]) -> Phase {
        match Block::decode(frame_data) {
            Ok(block) => return self.process_block(phase, &block),
            Err(block::BlockError::CrcMismatch { .. })
                if let Phase::Transferring(file) = &phase =>
            {
                if frame_data.first().and_then(|&b| BlockType::try_from(b).ok())
                    == Some(BlockType::Fin)
                {
                    self.ask_for_missing(file);
                }
            }
            Err(e) => {
                self.actions.push(Action::Error(format!("block decode error: {e}").into()));
            }
        }
        phase
    }

    fn process_block(&mut self, phase: Phase, block: &Block) -> Phase {
        // Handle ABORT in any state.
        if block.block_type == BlockType::Abort {
            self.actions.push(Action::Error("remote aborted transfer".into()));
            return Phase::Failed;
        }

        // Handle ERR in any state.
        if block.block_type == BlockType::Err {
            let msg = block::decode_err(&block.payload);
            self.actions.push(Action::Error(octets::between("remote error: ", msg, "")));
            return Phase::Failed;
        }

        match phase {
            Phase::AwaitInfo { largest } => self.process_await_info(largest, block),
            Phase::AwaitStart(file) => self.process_await_start(file, block),
            Phase::Transferring(file) => self.process_transferring(file, block),
            Phase::AwaitFinAck(file) => self.process_await_fin_ack(file, block),
            Phase::AwaitHandshake(_)
            | Phase::Sending(_)
            | Phase::Storing
            | Phase::Complete
            | Phase::Failed => phase,
        }
    }

    // -- Receiver: AwaitInfo --

    fn process_await_info(&mut self, largest: usize, block: &Block) -> Phase {
        if block.block_type != BlockType::Info {
            return Phase::AwaitInfo { largest };
        }
        match block::decode_info(&block.payload) {
            Ok(info) if info.file_size as usize > largest => self.refuse(format!(
                "FILESIZE {} is over the limit of {largest} bytes",
                info.file_size
            )),
            Ok(info) => {
                // Send START with offset=0 (no resume support yet).
                let start = block::encode_start(&StartFields { offset: 0, part_md5: None });
                self.send_block(&start);
                Phase::Transferring(Incoming::new(info))
            }
            Err(e) => self.refuse_malformed("INFO", &e),
        }
    }

    // -- Sender: AwaitStart --

    fn process_await_start(&mut self, file: Outgoing, block: &Block) -> Phase {
        if block.block_type != BlockType::Start {
            return Phase::AwaitStart(file);
        }
        let offset = match block::decode_start(&block.payload) {
            Ok(start) => start.offset,
            Err(e) => return self.refuse_malformed("START", &e),
        };
        let announced = file.info.file_size;
        if offset > announced {
            let why = format!("START at {offset} is past the {announced} bytes announced");
            return self.refuse(why);
        }
        file.sending([(offset, announced - offset)])
    }

    // -- Transferring --

    fn process_transferring(&mut self, mut file: Incoming, block: &Block) -> Phase {
        match block.block_type {
            BlockType::Data => {
                self.receive_data(&mut file, &block.payload);
                Phase::Transferring(file)
            }
            // Sender says all data sent. Check completeness.
            BlockType::Fin if file.hashed() == file.info.file_size => self.finish(file),
            BlockType::Fin => {
                self.ask_for_missing(&file);
                Phase::Transferring(file)
            }
            _ => Phase::Transferring(file),
        }
    }

    fn receive_data(&mut self, file: &mut Incoming, payload: &[u8]) {
        let (offset, data) = match block::decode_data(payload) {
            Ok(result) => result,
            Err(e) => {
                self.actions.push(Action::Error(format!("bad DATA block: {e}").into()));
                return;
            }
        };
        let announced = file.info.file_size;
        let Some(end) = reach(offset, data.len(), announced) else {
            let why = format!(
                "DATA at {offset} for {} bytes is past the {announced} bytes announced",
                data.len()
            );
            self.actions.push(Action::Error(why.into()));
            return;
        };
        file.accept(offset, end, &data);
    }

    fn finish(&mut self, file: Incoming) -> Phase {
        let expected_md5 = file.info.file_md5;
        let md5 = Digest::finish(file.md5_ctx);
        if md5 != expected_md5 {
            return self.refuse(format!("MD5 mismatch: expected {expected_md5}, got {md5}"));
        }
        self.actions.push(Action::Store { filename: file.info.filename, body: file.received });
        Phase::Storing
    }

    // -- Sender: AwaitFinAck --

    fn process_await_fin_ack(&mut self, file: Outgoing, block: &Block) -> Phase {
        match block.block_type {
            BlockType::FinAck => {
                self.actions.push(Action::Complete);
                Phase::Complete
            }
            BlockType::Req => {
                // Retransmit requested blocks.
                let Ok(entries) = block::decode_req(&block.payload) else {
                    return Phase::AwaitFinAck(file);
                };
                let announced = file.info.file_size;
                for &(offset, length) in &entries {
                    if reach(offset, length, announced).is_none() {
                        return self.refuse(format!(
                            "REQ at {offset} for {length} bytes is past the {announced} bytes announced"
                        ));
                    }
                }
                let asked: u64 = entries.iter().map(|&(_, length)| u64::from(length)).sum();
                if asked > u64::from(announced) {
                    return self.refuse(format!(
                        "REQ for {asked} bytes is more than the {announced} bytes announced"
                    ));
                }
                file.sending(entries)
            }
            _ => Phase::AwaitFinAck(file),
        }
    }

    // -----------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------

    fn ask_for_missing(&mut self, file: &Incoming) {
        let req = block::encode_req(&file.missing());
        self.send_block(&req);
    }

    fn refuse_malformed(&mut self, what: &str, e: &block::BlockError) -> Phase {
        self.send_block(&block::encode_err(&format!("bad {what}: {e}")));
        self.actions.push(Action::Error(format!("bad {what} block: {e}").into()));
        Phase::Failed
    }

    fn refuse(&mut self, why: String) -> Phase {
        self.send_block(&block::encode_err(&why));
        self.actions.push(Action::Error(why.into()));
        Phase::Failed
    }

    fn send_block(&mut self, block: &Block) {
        let wire = block.encode();
        let framed = urf::kiss::fended(&wire);
        self.actions.push(Action::Send(framed));
    }

    fn send_next(&mut self, mut file: Outgoing) -> Phase {
        if let Some(block) = file.next_block() {
            self.send_block(&block);
            return Phase::Sending(file);
        }
        self.send_block(&block::encode_fin());
        Phase::AwaitFinAck(file)
    }
}

impl Outgoing {
    fn new(info: InfoFields, body: Vec<u8>, block_size: u32) -> Self {
        Self { info, body, block_size, unsent: VecDeque::new() }
    }

    fn sending(mut self, spans: impl IntoIterator<Item = (u32, u32)>) -> Phase {
        self.unsent = spans.into_iter().filter(|&(_, length)| length > 0).collect();
        Phase::Sending(self)
    }

    fn next_block(&mut self) -> Option<Block> {
        let (offset, length) = self.unsent.pop_front()?;
        let taken = length.min(self.block_size);
        if taken < length {
            self.unsent.push_front((offset + taken, length - taken));
        }
        let from = (offset as usize).min(self.body.len());
        let to = from.saturating_add(taken as usize).min(self.body.len());
        Some(block::encode_data(offset, &self.body[from..to]))
    }
}

impl Incoming {
    fn new(info: InfoFields) -> Self {
        Self {
            info,
            received: Vec::new(),
            md5_ctx: <md5::Md5 as md5::Digest>::new(),
            held: BTreeMap::new(),
        }
    }

    fn hashed(&self) -> u32 {
        u32::try_from(self.received.len()).expect("the data ends within the announced size")
    }

    fn accept(&mut self, offset: u32, end: u32, data: &[u8]) {
        if end <= self.hashed() {
            return;
        }
        if offset > self.hashed() {
            self.hold(offset, end, data);
            return;
        }
        self.extend(&data[(self.hashed() - offset) as usize..]);
        loop {
            let hashed = self.hashed();
            let Some(entry) = self.held.first_entry() else { break };
            if *entry.key() > hashed {
                break;
            }
            let (offset, data) = entry.remove_entry();
            if let Some(fresh) = data.get((hashed - offset) as usize..) {
                self.extend(fresh);
            }
        }
    }

    fn hold(&mut self, offset: u32, end: u32, data: &[u8]) {
        for (at, length) in self.gaps(offset, end) {
            let from = (at - offset) as usize;
            self.held.insert(at, data[from..from + length as usize].to_vec());
        }
    }

    fn extend(&mut self, data: &[u8]) {
        <md5::Md5 as md5::Digest>::update(&mut self.md5_ctx, data);
        self.received.extend_from_slice(data);
    }

    fn missing(&self) -> Vec<(u32, u32)> {
        let mut gaps = self.gaps(self.hashed(), self.info.file_size);
        gaps.truncate(REQ_ENTRIES);
        gaps
    }

    fn gaps(&self, from: u32, to: u32) -> Vec<(u32, u32)> {
        let before = self.held.range(..from).next_back();
        let mut gaps = Vec::new();
        let mut at = from;
        for (&offset, data) in before.into_iter().chain(self.held.range(from..to)) {
            if offset > at {
                gaps.push((at, offset - at));
            }
            at = at.max(offset + u32::try_from(data.len()).unwrap_or(u32::MAX));
        }
        if at < to {
            gaps.push((at, to - at));
        }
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

    const LARGEST: usize = 64;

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

    fn drained(session: &mut DidaditSession) -> Vec<Action> {
        let mut drained = Vec::new();
        loop {
            let mut actions = session.drain_actions();
            if actions.is_empty() {
                return drained;
            }
            drained.append(&mut actions);
        }
    }

    /// Transfer pending Send actions from `from` into `to` as raw bytes.
    ///
    /// Drains `from`'s actions but does NOT drain `to`'s — the caller
    /// can inspect `to`'s state and drain its actions separately.
    fn step(from: &mut DidaditSession, to: &mut DidaditSession) {
        let actions = drained(from);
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
        step(receiver, sender); // START → sender; sender has the blocks to send.
        assert_eq!(sender.state(), State::Sending);
        assert_eq!(receiver.state(), State::Transferring);
    }

    // -- Handshake tests --

    #[test]
    fn sender_sends_handshake_on_connect() {
        let mut sender = DidaditSession::new_sender(test_info(), b"0123456789".to_vec());
        sender.on_connected();
        let actions = sender.drain_actions();
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], Action::Send(data) if data == HANDSHAKE_INIT));
    }

    #[test]
    fn receiver_responds_to_handshake() {
        let mut receiver = DidaditSession::new_receiver(LARGEST);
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
        let mut receiver = DidaditSession::new_receiver(LARGEST);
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
        let mut receiver = DidaditSession::new_receiver(LARGEST);
        receiver.receive_bytes(HANDSHAKE_INIT);
        receiver.drain_actions();
        let info = Block { block_type: BlockType::Info, payload: b"FILENAME=x\r".to_vec() };
        receiver.receive_bytes(&urf::kiss::fended(&info.encode()));
        assert_eq!(
            receiver.drain_actions(),
            vec![
                Action::Send(urf::kiss::fended(
                    &block::encode_err("bad INFO: missing required field: FILESIZE").encode()
                )),
                Action::Error("bad INFO block: missing required field: FILESIZE".into()),
            ]
        );
        assert_eq!(receiver.state(), State::Failed);
    }

    fn answer_to_info(file_size: u32, largest: usize) -> Vec<Action> {
        let mut receiver = DidaditSession::new_receiver(largest);
        receiver.receive_bytes(HANDSHAKE_INIT);
        receiver.drain_actions();
        let info = block::encode_info(&InfoFields { file_size, ..test_info() });
        receiver.receive_bytes(&urf::kiss::fended(&info.encode()));
        receiver.drain_actions()
    }

    #[test]
    fn a_file_as_large_as_the_receiver_takes_is_started() {
        let start =
            [&b"\xc0\x02\x09\x00\x2b\x61\x00\x00\x00"[..], &[0; 16], b"OFFSET=0\r\xc0"].concat();
        assert_eq!(answer_to_info(10, 10), vec![Action::Send(start)]);
    }

    #[test]
    fn a_file_larger_than_the_receiver_takes_is_refused_with_an_err() {
        let refusal = [
            &b"\xc0\x03\x29\x00\xcc\xc6\x00\x00\x00"[..],
            &[0; 16],
            b"FILESIZE 11 is over the limit of 10 bytes\xc0",
        ]
        .concat();
        assert_eq!(
            answer_to_info(11, 10),
            vec![
                Action::Send(refusal),
                Action::Error("FILESIZE 11 is over the limit of 10 bytes".into()),
            ]
        );
    }

    #[test]
    fn what_is_heard_before_the_handshake_is_not_kept() {
        let mut receiver = DidaditSession::new_receiver(LARGEST);
        receiver.receive_bytes(&[b'x'; 4096]);
        receiver.receive_bytes(b"ready\n#DIDA");
        assert_eq!(receiver.handshake_buf, b"eady\n#DIDA");
        receiver.receive_bytes(b"DIT#\n");
        assert_eq!(receiver.drain_actions(), vec![Action::Send(HANDSHAKE_OK.to_vec())]);
    }

    #[test]
    fn a_start_block_that_will_not_parse_is_refused_with_an_err() {
        let mut sender = DidaditSession::new_sender(test_info(), b"0123456789".to_vec());
        sender.on_connected();
        sender.receive_bytes(HANDSHAKE_OK);
        sender.drain_actions();
        assert_eq!(sender.state(), State::AwaitStart);
        let start = Block { block_type: BlockType::Start, payload: b"OFFSET=x\r".to_vec() };
        sender.receive_bytes(&urf::kiss::fended(&start.encode()));
        assert_eq!(
            sender.drain_actions(),
            vec![
                Action::Send(urf::kiss::fended(
                    &block::encode_err("bad START: invalid value for field: OFFSET").encode()
                )),
                Action::Error("bad START block: invalid value for field: OFFSET".into()),
            ]
        );
        assert_eq!(sender.state(), State::Failed);
    }

    #[test]
    fn a_start_past_the_announced_size_is_refused_with_an_err() {
        let mut sender = DidaditSession::new_sender(test_info(), b"0123456789".to_vec());
        sender.on_connected();
        sender.receive_bytes(HANDSHAKE_OK);
        sender.drain_actions();
        let start = Block { block_type: BlockType::Start, payload: b"OFFSET=11\r".to_vec() };
        sender.receive_bytes(&urf::kiss::fended(&start.encode()));
        let refusal = [
            &b"\xc0\x03\x2a\x00\xa4\xc5\x00\x00\x00"[..],
            &[0; 16],
            b"START at 11 is past the 10 bytes announced\xc0",
        ]
        .concat();
        assert_eq!(
            sender.drain_actions(),
            vec![
                Action::Send(refusal),
                Action::Error("START at 11 is past the 10 bytes announced".into()),
            ]
        );
        assert_eq!(sender.state(), State::Failed);
    }

    // -- Full transfer: small file --

    #[test]
    fn full_transfer_small_file() {
        let file_data = b"0123456789";
        let mut sender = DidaditSession::new_sender(test_info(), file_data.to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);

        run_to_transferring(&mut sender, &mut receiver);

        // Relay DATA + FIN → receiver.
        step(&mut sender, &mut receiver);
        assert_eq!(receiver.drain_actions(), vec![store(file_data)]);
        receiver.stored();
        assert_eq!(receiver.state(), State::Complete);

        step(&mut receiver, &mut sender);
        assert_eq!(sender.state(), State::Complete);
        assert_eq!(sender.drain_actions(), vec![Action::Complete]);
    }

    // -- Abort --

    #[test]
    fn sender_abort_mid_transfer() {
        let mut sender = DidaditSession::new_sender(test_info(), b"0123456789".to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);

        run_to_transferring(&mut sender, &mut receiver);
        sender.drain_actions(); // Discard the blocks.

        // Inject an ABORT block into receiver.
        let abort = block::Block { block_type: block::BlockType::Abort, payload: Vec::new() };
        let wire = abort.encode();
        let framed = urf::kiss::fended(&wire);
        receiver.receive_bytes(&framed);

        let actions = receiver.drain_actions();
        assert_eq!(receiver.state(), State::Failed);
        assert!(actions.iter().any(|a| matches!(a, Action::Error(_))));
    }

    #[test]
    fn data_beyond_the_announced_size_is_refused_not_stored() {
        let mut sender = DidaditSession::new_sender(test_info(), b"0123456789".to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);
        run_to_transferring(&mut sender, &mut receiver);
        receiver.drain_actions();

        let wire = block::encode_data(4000, b"xx").encode();
        receiver.receive_bytes(&urf::kiss::fended(&wire));
        let actions = receiver.drain_actions();
        assert!(!actions.iter().any(|a| matches!(a, Action::Store { .. })), "{actions:?}");
        assert!(
            actions.iter().any(|a| matches!(a, Action::Error(e) if e == "DATA at 4000 for 2 bytes is past the 10 bytes announced")),
            "{actions:?}"
        );
    }

    #[test]
    fn a_retransmit_request_past_the_announced_size_is_refused() {
        let mut sender = DidaditSession::new_sender(test_info(), b"0123456789".to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);
        run_to_transferring(&mut sender, &mut receiver);
        drained(&mut sender);

        sender.receive_bytes(&collect_sends(&[req(&[(4000, 2)])]));
        let refusal = [
            &b"\xc0\x03\x36\x00\xda\x30\x00\x00\x00"[..],
            &[0; 16],
            b"REQ at 4000 for 2 bytes is past the 10 bytes announced\xc0",
        ]
        .concat();
        assert_eq!(
            drained(&mut sender),
            vec![
                Action::Send(refusal),
                Action::Error("REQ at 4000 for 2 bytes is past the 10 bytes announced".into()),
            ]
        );
        assert_eq!(sender.state(), State::Failed);
    }

    #[test]
    fn a_retransmit_request_for_more_than_the_whole_file_is_refused() {
        let mut sender = DidaditSession::new_sender(test_info(), b"0123456789".to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);
        run_to_transferring(&mut sender, &mut receiver);
        drained(&mut sender);

        sender.receive_bytes(&collect_sends(&[req(&[(0, 10), (0, 10)])]));
        let refusal = [
            &b"\xc0\x03\x34\x00\xbf\x7b\x00\x00\x00"[..],
            &[0; 16],
            b"REQ for 20 bytes is more than the 10 bytes announced\xc0",
        ]
        .concat();
        assert_eq!(
            drained(&mut sender),
            vec![
                Action::Send(refusal),
                Action::Error("REQ for 20 bytes is more than the 10 bytes announced".into()),
            ]
        );
        assert_eq!(sender.state(), State::Failed);
    }

    fn sending_in_fives() -> DidaditSession {
        let block_size = std::num::NonZeroU16::new(5).unwrap();
        let mut sender =
            DidaditSession::with_block_size(test_info(), b"0123456789".to_vec(), block_size);
        run_to_transferring(&mut sender, &mut DidaditSession::new_receiver(LARGEST));
        sender
    }

    #[test]
    fn a_file_is_encoded_a_block_at_a_time_as_its_blocks_are_taken() {
        let mut sender = sending_in_fives();
        let first = [&b"\xc0\x04\x09\x00\x24\xd6\x00\x00\x00"[..], &[0; 20], b"01234\xc0"].concat();
        assert_eq!(sender.actions, vec![]);
        assert_eq!(sender.drain_actions(), vec![Action::Send(first)]);
        assert_eq!(sender.actions, vec![]);
        assert_eq!(sender.drain_actions(), vec![data(5, b"56789")]);
        assert_eq!(sender.state(), State::Sending);
        assert_eq!(sender.drain_actions(), vec![Action::Send(fin())]);
        assert_eq!(sender.state(), State::AwaitFinAck);
        assert_eq!(sender.drain_actions(), vec![]);
    }

    #[test]
    fn a_retransmit_request_is_answered_a_block_at_a_time() {
        let mut sender = sending_in_fives();
        drained(&mut sender);

        sender.receive_bytes(&collect_sends(&[req(&[(1, 7), (9, 1), (4, 0)])]));
        assert_eq!(sender.drain_actions(), vec![data(1, b"12345")]);
        assert_eq!(sender.drain_actions(), vec![data(6, b"67")]);
        assert_eq!(sender.drain_actions(), vec![data(9, b"9")]);
        assert_eq!(sender.drain_actions(), vec![Action::Send(fin())]);
        assert_eq!(sender.drain_actions(), vec![]);
    }

    #[test]
    fn a_retransmit_request_heard_while_another_is_being_answered_adds_nothing() {
        let mut sender = sending_in_fives();
        drained(&mut sender);

        let whole = req(&[(0, 10)]);
        sender.receive_bytes(&collect_sends(&[whole.clone(), whole]));
        assert_eq!(
            drained(&mut sender),
            vec![data(0, b"01234"), data(5, b"56789"), Action::Send(fin())]
        );
    }

    // -- Error block --

    #[test]
    fn receiver_rejects_with_err_block() {
        let mut sender = DidaditSession::new_sender(test_info(), b"0123456789".to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);

        // Handshake + sender sends INFO.
        sender.on_connected();
        step(&mut sender, &mut receiver);
        step(&mut receiver, &mut sender);
        // Sender is now AwaitStart.
        assert_eq!(sender.state(), State::AwaitStart);

        // Inject an ERR block as if receiver rejected.
        let err = block::encode_err("file rejected");
        let wire = err.encode();
        let framed = urf::kiss::fended(&wire);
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

    #[test]
    fn the_text_of_an_err_block_is_passed_on_as_the_octets_that_came() {
        let mut sender = DidaditSession::new_sender(test_info(), b"0123456789".to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);
        sender.on_connected();
        step(&mut sender, &mut receiver);
        step(&mut receiver, &mut sender);
        sender.drain_actions();

        let err = Block { block_type: BlockType::Err, payload: b"disque plein \xE9".to_vec() };
        sender.receive_bytes(&urf::kiss::fended(&err.encode()));
        assert_eq!(
            sender.drain_actions(),
            [Action::Error(BString::from(&b"remote error: disque plein \xE9"[..]))]
        );
    }

    // -- MD5 mismatch --

    #[test]
    fn md5_mismatch_is_refused_with_an_err_block() {
        let mut info = test_info();
        info.file_md5 = "0000000000000000000000000000dead".parse().unwrap();

        let mut sender = DidaditSession::new_sender(info, b"0123456789".to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);

        run_to_transferring(&mut sender, &mut receiver);
        receiver.drain_actions();

        step(&mut sender, &mut receiver);
        let mismatch = "MD5 mismatch: expected 0000000000000000000000000000dead, \
                        got 781e5e245d69b566979b86e28d23f2c7";
        let rx_actions = receiver.drain_actions();
        assert_eq!(receiver.state(), State::Failed);
        assert_eq!(
            rx_actions,
            vec![
                Action::Send(urf::kiss::fended(&block::encode_err(mismatch).encode())),
                Action::Error(mismatch.into()),
            ]
        );

        sender.receive_bytes(&collect_sends(&rx_actions));
        assert_eq!(sender.state(), State::Failed);
        assert_eq!(
            sender.drain_actions(),
            vec![Action::Error(format!("remote error: {mismatch}").into())]
        );
    }

    // -- State transitions --

    #[test]
    fn sender_state_transitions() {
        let mut sender = DidaditSession::new_sender(test_info(), b"0123456789".to_vec());
        assert_eq!(sender.state(), State::AwaitHandshake);

        sender.on_connected();
        assert_eq!(sender.state(), State::AwaitHandshake);

        sender.receive_bytes(HANDSHAKE_OK);
        assert_eq!(sender.state(), State::AwaitStart);
    }

    #[test]
    fn receiver_state_transitions() {
        let mut receiver = DidaditSession::new_receiver(LARGEST);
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

        let mut sender = DidaditSession::new_sender(info, file_data.to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);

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
        let framed = urf::kiss::fended(&wire);
        sender.receive_bytes(&framed);

        assert_eq!(
            drained(&mut sender),
            vec![
                Action::Send(urf::kiss::fended(&block::encode_data(5, b"56789").encode())),
                Action::Send(urf::kiss::fended(&block::encode_fin().encode())),
            ]
        );
        assert_eq!(sender.state(), State::AwaitFinAck);
    }

    // -- Selective retransmit --

    #[test]
    fn a_lost_block_is_asked_for_again_and_only_it() {
        let file_data = b"0123456789";
        let info = InfoFields::for_body("test.bin".into(), file_data, None).unwrap();
        let mut sender = DidaditSession::with_block_size(
            info,
            file_data.to_vec(),
            std::num::NonZeroU16::new(5).unwrap(),
        );
        let mut receiver = DidaditSession::new_receiver(LARGEST);
        run_to_transferring(&mut sender, &mut receiver);
        let sent = drained(&mut sender);
        assert_eq!(sent, vec![data(0, b"01234"), data(5, b"56789"), Action::Send(fin())]);

        receiver.receive_bytes(&collect_sends(&sent[1..]));
        assert_eq!(receiver.drain_actions(), vec![req(&[(0, 5)])]);

        sender.receive_bytes(&urf::kiss::fended(&block::encode_req(&[(0, 5)]).encode()));
        assert_eq!(drained(&mut sender), vec![data(0, b"01234"), Action::Send(fin())]);
        receiver.receive_bytes(&collect_sends(&[data(0, b"01234"), Action::Send(fin())]));
        assert_eq!(receiver.drain_actions(), vec![store(file_data)]);
        assert_eq!(receiver.state(), State::Storing);
    }

    #[test]
    fn blocks_heard_out_of_order_and_twice_are_handed_back_as_the_file() {
        let file_data = b"0123456789";
        let info = InfoFields::for_body("test.bin".into(), file_data, None).unwrap();
        let mut sender = DidaditSession::new_sender(info, file_data.to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);
        run_to_transferring(&mut sender, &mut receiver);
        sender.drain_actions();

        for (offset, bytes) in
            [(3, &b"345"[..]), (0, b"012"), (0, b"012"), (6, b"6789"), (2, b"2345"), (3, b"345")]
        {
            receiver.receive_bytes(&collect_sends(&[data(offset, bytes)]));
        }
        receiver.receive_bytes(&fin());
        assert_eq!(receiver.drain_actions(), vec![store(file_data)]);
    }

    const FINACK: &[u8] = b"\xc0\x07\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\xc0";

    fn receiver_sent(blocks: &[u8]) -> DidaditSession {
        let mut sender = DidaditSession::new_sender(test_info(), b"0123456789".to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);
        run_to_transferring(&mut sender, &mut receiver);
        receiver.receive_bytes(blocks);
        receiver
    }

    #[test]
    fn a_file_is_acknowledged_only_when_it_is_said_to_be_stored() {
        let blocks = [collect_sends(&[data(0, b"0123456789")]), fin()].concat();
        let mut receiver = receiver_sent(&blocks);
        assert_eq!(receiver.drain_actions(), vec![store(b"0123456789")]);
        assert_eq!(receiver.drain_actions(), vec![]);

        receiver.stored();
        assert_eq!(receiver.drain_actions(), vec![Action::Send(FINACK.to_vec()), Action::Complete]);
        assert_eq!(receiver.state(), State::Complete);
    }

    #[test]
    fn a_file_that_is_not_stored_is_answered_with_an_err_that_says_why() {
        let blocks = [collect_sends(&[data(0, b"0123456789")]), fin()].concat();
        let mut receiver = receiver_sent(&blocks);
        receiver.drain_actions();

        receiver.not_stored("the disk is full");
        let refusal =
            [&b"\xc0\x03\x10\x00\x79\x82\x00\x00\x00"[..], &[0; 16], b"the disk is full\xc0"]
                .concat();
        assert_eq!(
            receiver.drain_actions(),
            vec![Action::Send(refusal), Action::Error("the disk is full".into())]
        );
        assert_eq!(receiver.state(), State::Failed);
    }

    #[test]
    fn an_abort_behind_the_fin_does_not_undo_a_file_that_has_arrived() {
        let abort = Block { block_type: BlockType::Abort, payload: Vec::new() };
        let blocks =
            [collect_sends(&[data(0, b"0123456789")]), fin(), urf::kiss::fended(&abort.encode())]
                .concat();
        let mut receiver = receiver_sent(&blocks);
        assert_eq!(receiver.drain_actions(), vec![store(b"0123456789")]);

        receiver.stored();
        assert_eq!(receiver.drain_actions(), vec![Action::Send(FINACK.to_vec()), Action::Complete]);
    }

    fn held(receiver: &DidaditSession) -> Vec<(u32, &[u8])> {
        let Phase::Transferring(file) = &receiver.phase else { panic!("{receiver:?}") };
        file.held.iter().map(|(&offset, data)| (offset, &data[..])).collect()
    }

    #[test]
    fn blocks_that_overlap_are_held_once() {
        let receiver = receiver_sent(&collect_sends(&[
            data(1, b"123456789"),
            data(2, b"23456789"),
            data(3, b"3456789"),
        ]));
        assert_eq!(held(&receiver), [(1, &b"123456789"[..])]);
    }

    #[test]
    fn a_block_is_held_for_the_octets_that_no_other_has() {
        let mut receiver = receiver_sent(&collect_sends(&[
            data(3, b"345"),
            data(1, b"1234"),
            data(5, b"567"),
            data(5, b"56789"),
        ]));
        assert_eq!(held(&receiver), [(1, &b"12"[..]), (3, b"345"), (6, b"67"), (8, b"89")]);

        receiver.receive_bytes(&fin());
        assert_eq!(receiver.drain_actions(), vec![req(&[(0, 1)])]);
        receiver.receive_bytes(&collect_sends(&[data(0, b"0"), Action::Send(fin())]));
        assert_eq!(receiver.drain_actions(), vec![store(b"0123456789")]);
    }

    #[test]
    fn the_longest_block_is_heard_with_every_octet_of_it_escaped() {
        let chat = Block { block_type: BlockType::Chat, payload: vec![0xC0; 65_535] };
        let mut receiver = receiver_sent(&urf::kiss::fended(&chat.encode()));
        assert_eq!(receiver.drain_actions(), vec![]);
        assert_eq!(receiver.state(), State::Transferring);
    }

    #[test]
    fn octets_with_no_fend_past_the_longest_block_end_the_transfer() {
        let mut receiver = receiver_sent(&vec![b'x'; 131_118]);
        assert_eq!(receiver.drain_actions(), vec![]);
        assert_eq!(receiver.state(), State::Transferring);

        receiver.receive_bytes(b"x");
        let refusal = [
            &b"\xc0\x03\x24\x00\x27\x38\x00\x00\x00"[..],
            &[0; 16],
            b"a frame is longer than 131118 octets\xc0",
        ]
        .concat();
        assert_eq!(
            receiver.drain_actions(),
            vec![
                Action::Send(refusal),
                Action::Error("a frame is longer than 131118 octets".into()),
            ]
        );
        assert_eq!(receiver.state(), State::Failed);
    }

    fn store(body: &[u8]) -> Action {
        Action::Store { filename: "test.bin".into(), body: body.to_vec() }
    }

    fn data(offset: u32, bytes: &[u8]) -> Action {
        Action::Send(urf::kiss::fended(&block::encode_data(offset, bytes).encode()))
    }

    fn fin() -> Vec<u8> {
        urf::kiss::fended(&block::encode_fin().encode())
    }

    fn corrupt(block: &Block) -> Vec<u8> {
        let mut wire = block.encode();
        wire[3] ^= 0x01;
        urf::kiss::fended(&wire)
    }

    fn req(entries: &[(u32, u32)]) -> Action {
        Action::Send(urf::kiss::fended(&block::encode_req(entries).encode()))
    }

    #[test]
    fn a_data_block_that_fails_its_crc_is_dropped_and_asked_for_when_the_fin_comes() {
        let file_data = b"0123456789";
        let info = InfoFields::for_body("test.bin".into(), file_data, None).unwrap();
        let mut sender = DidaditSession::with_block_size(
            info,
            file_data.to_vec(),
            std::num::NonZeroU16::new(5).unwrap(),
        );
        let mut receiver = DidaditSession::new_receiver(LARGEST);
        run_to_transferring(&mut sender, &mut receiver);
        let sent = drained(&mut sender);

        receiver.receive_bytes(&corrupt(&block::encode_data(0, &file_data[..5])));
        assert_eq!(receiver.drain_actions(), vec![]);
        assert_eq!(receiver.state(), State::Transferring);

        receiver.receive_bytes(&collect_sends(&sent[1..]));
        assert_eq!(receiver.drain_actions(), vec![req(&[(0, 5)])]);
    }

    fn settle(sender: &mut DidaditSession, receiver: &mut DidaditSession) -> Vec<Action> {
        let mut heard = Vec::new();
        loop {
            let mut to_rx = Vec::new();
            for action in sender.drain_actions() {
                match action {
                    Action::Send(bytes) => to_rx.extend_from_slice(&bytes),
                    other => heard.push(other),
                }
            }
            let mut answers = receiver.drain_actions();
            if answers.iter().any(|a| matches!(a, Action::Store { .. })) {
                receiver.stored();
                answers.extend(receiver.drain_actions());
            }
            let mut to_tx = Vec::new();
            for action in answers {
                match action {
                    Action::Send(bytes) => to_tx.extend_from_slice(&bytes),
                    other => heard.push(other),
                }
            }
            if to_rx.is_empty() && to_tx.is_empty() {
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
        let mut sender = DidaditSession::with_block_size(
            info,
            file_data.to_vec(),
            std::num::NonZeroU16::new(5).unwrap(),
        );
        let mut receiver = DidaditSession::new_receiver(LARGEST);
        run_to_transferring(&mut sender, &mut receiver);
        let sent = drained(&mut sender);
        receiver.receive_bytes(&corrupt(&block::encode_data(0, &file_data[..5])));
        receiver.receive_bytes(&collect_sends(&sent[1..]));

        let heard = settle(&mut sender, &mut receiver);
        assert_eq!(heard, vec![store(file_data), Action::Complete, Action::Complete]);
        assert_eq!((sender.state(), receiver.state()), (State::Complete, State::Complete));
    }

    #[test]
    fn a_fin_that_fails_its_crc_is_answered_with_what_is_missing_and_the_sender_ends_again() {
        let file_data = b"0123456789";
        let info = InfoFields::for_body("test.bin".into(), file_data, None).unwrap();
        let mut sender = DidaditSession::new_sender(info, file_data.to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);
        run_to_transferring(&mut sender, &mut receiver);
        let sent = drained(&mut sender);
        assert_eq!(sender.state(), State::AwaitFinAck);
        let Action::Send(data) = &sent[0] else { panic!("{sent:?}") };
        receiver.receive_bytes(data);
        receiver.receive_bytes(&corrupt(&block::encode_fin()));
        let heard = receiver.drain_actions();
        assert_eq!(heard.last(), Some(&req(&[])));
        assert_eq!(receiver.state(), State::Transferring);

        sender.receive_bytes(&collect_sends(&heard));
        step(&mut sender, &mut receiver);
        assert_eq!(receiver.state(), State::Storing);
        receiver.stored();
        step(&mut receiver, &mut sender);
        assert_eq!(sender.drain_actions(), vec![Action::Complete]);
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

        let mut sender = DidaditSession::new_sender(info, file_data.to_vec());
        let mut receiver = DidaditSession::new_receiver(LARGEST);

        run_to_transferring(&mut sender, &mut receiver);

        step(&mut sender, &mut receiver);

        let stored = Action::Store { filename: "hello.txt".into(), body: file_data.to_vec() };
        assert_eq!(receiver.drain_actions(), vec![stored]);
        receiver.stored();
        step(&mut receiver, &mut sender);
        assert_eq!(sender.drain_actions(), vec![Action::Complete]);
    }
}
