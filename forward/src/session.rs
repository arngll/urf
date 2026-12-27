// SPDX-License-Identifier: ISC

//! Forward session state machine — typestate phases, no I/O.
//!
//! The FBB forwarding session progresses through strictly-sequential
//! phases, each modeled as a separate type.  Line-oriented phases
//! ([`LinePhase`]) accept a line via [`LinePhase::process_line`]; binary
//! phases ([`BinaryPhase`]) accept raw bytes via
//! [`BinaryPhase::process_data`].  The type system enforces which
//! input method is valid at each point — callers cannot feed binary
//! data to a line phase or vice versa.
//!
//! All methods consume `self` and return `(Vec<FwdAction>, transition)`
//! where the transition indicates the next phase.  The caller dispatches
//! actions (send data, store message, etc.) and drives the next phase.

use std::collections::VecDeque;

use bstr::{BStr, BString, ByteSlice};
use jiff::Timestamp;

use crate::fbb::Line;
use crate::fbb::bodies::{self, Bodies};
use crate::fbb::lzhuf;
use crate::fbb::proposal;
use crate::fbb::proposal::Checksum;
use crate::fbb::proposal::Disposition;
use crate::fbb::proposal::NotAName;
use crate::fbb::proposal::Proposal;
use crate::fbb::proposal::ProposalError;
use crate::fbb::sid;
use crate::fbb::sid::{Offer, SidFlags};
use urf_mail::Attachment;
use urf_mail::Delivery;

use crate::didadit::block::InfoFields;
use crate::didadit::block::TooLarge;
use crate::didadit::session::Action as DidaditAction;
use crate::didadit::session::DidaditSession;
use crate::fbb::transfer;
use urf_config::ForwardRemoteConfig;
use urf_config::Forwarding;
use urf_mail::{message, octets};

// ---------------------------------------------------------------------------
// Actions & TX entry
// ---------------------------------------------------------------------------

/// Actions produced by the forward session for the caller to handle.
#[derive(Debug, PartialEq, Eq)]
pub enum FwdAction {
    /// Send raw data to the remote end.
    Send(Vec<u8>),
    /// Store a received message.
    StoreMessage(Delivery),
    /// Mark a message as forwarded.
    MarkForwarded {
        msg_id: message::Id,
    },
    MarkRefused {
        msg_id: message::Id,
    },
    LeaveQueued {
        msg_id: message::Id,
    },
    /// Protocol error.
    Error(Error),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the partner's SID offers no compressed forwarding")]
    NoCompressedForwarding,
    #[error("compressing {bid:?}: {reason}")]
    Compress { bid: BString, reason: lzhuf::Error },
    #[error("encoding a body: {0}")]
    Encode(transfer::TransferError),
    #[error("{0}")]
    Proposal(ProposalError),
    #[error("DIDADIT {side}: {reason}")]
    Didadit { side: &'static str, reason: String },
    #[error("DIDADIT send: the sender was given data")]
    SenderGivenData,
    #[error("binary transfer: {0}")]
    Transfer(transfer::TransferError),
    #[error("unexpected body data")]
    UnexpectedBody,
    #[error("{0}")]
    Body(lzhuf::Error),
}

/// An outgoing message queued for forwarding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxEntry {
    pub proposal: proposal::Message,
    pub msg_id: message::Id,
    pub body: Vec<u8>,
    /// Message creation timestamp.
    pub created: Timestamp,
    /// Message subject line (for B2 EM container).
    pub subject: message::Subject,
    pub attachments: Vec<Attachment>,
}

impl TxEntry {
    /// The title written in the transfer header: the subject, or the BID
    /// when the message has none.
    fn title(&self) -> message::Subject {
        if self.subject.is_empty() {
            return self.proposal.header.bid.as_bstr().into();
        }
        let longest = transfer::MAX_TITLE_LEN;
        let end = match self.subject.to_str() {
            Ok(subject) => subject.floor_char_boundary(longest),
            Err(_) => self.subject.len().min(longest),
        };
        self.subject[..end].into()
    }
}

#[derive(Debug)]
struct Queue {
    entries: Vec<TxEntry>,
    max_block: usize,
}

impl Queue {
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn next_batch(&mut self) -> Vec<TxEntry> {
        let mut size = 0;
        let mut taken = 0;
        for entry in &self.entries {
            taken += 1;
            size += entry.body.len();
            if taken == BATCH || size > self.max_block {
                break;
            }
        }
        self.entries.drain(..taken).collect()
    }

    fn leave_what_cannot_go_by(&mut self, agreed: &Agreed) -> Vec<FwdAction> {
        if agreed.carries_files() {
            return Vec::new();
        }
        self.entries
            .extract_if(.., |entry| !entry.attachments.is_empty())
            .map(|entry| FwdAction::LeaveQueued { msg_id: entry.msg_id })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Shared context (post-SID negotiation)
// ---------------------------------------------------------------------------

/// Protocol parameters negotiated during SID exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transfer {
    Blocks(Bodies),
    Didadit,
}

impl Transfer {
    fn agreed(ours: SidFlags, theirs: SidFlags) -> Option<Self> {
        // Negotiate DIDADIT — both sides must advertise.
        // DIDADIT and B2 are mutually exclusive; DIDADIT wins.
        if ours.contains(SidFlags::DIDADIT) && theirs.contains(SidFlags::DIDADIT) {
            Some(Self::Didadit)
        } else {
            ours.bodies(theirs).map(Self::Blocks)
        }
    }
}

#[derive(Debug)]
struct Proposed {
    proposal: Proposal,
    msg_id: message::Id,
    created: Timestamp,
    title: message::Subject,
    wire: Vec<u8>,
}

impl Transfer {
    fn propose(self, entry: TxEntry) -> Result<Proposed, lzhuf::Error> {
        let title = entry.title();
        let TxEntry { proposal, msg_id, body, created, subject: _, attachments } = entry;
        let (proposal, wire) = match self {
            Self::Blocks(bodies) => bodies.pack(proposal, created, &title, &body, attachments)?,
            Self::Didadit => (Proposal::Message(proposal), body),
        };
        Ok(Proposed { proposal, msg_id, created, title, wire })
    }
}

// ---------------------------------------------------------------------------
// Phase types
// ---------------------------------------------------------------------------

/// Phase 1: waiting for the remote's SID banner.
///
/// Created by [`AwaitingSid::new_outgoing`]; wrap in [`LinePhase`] and
/// feed lines.
#[derive(Debug)]
pub struct AwaitingSid {
    our_sid: SidFlags,
    forwarding: Forwarding,
    tx_queue: Queue,
}

#[derive(Debug)]
pub struct AwaitingPrompt {
    our_sid: SidFlags,
    agreed: Agreed,
    tx_queue: Queue,
}

#[derive(Debug)]
enum Agreed {
    Transfer(Transfer),
    Mbl { ctrl_z: bool },
}

impl Agreed {
    fn carries_files(&self) -> bool {
        match self {
            Self::Transfer(Transfer::Blocks(Bodies::B2)) => true,
            Self::Transfer(Transfer::Blocks(Bodies::B0 | Bodies::B1) | Transfer::Didadit)
            | Self::Mbl { .. } => false,
        }
    }
}

/// Phase 2a: our proposals have been sent, waiting for the remote's FS
/// (accept/reject) response line.
#[derive(Debug)]
pub struct AwaitingFs {
    transfer: Transfer,
    batch: Vec<Proposed>,
    rest: Queue,
}

/// Phase 2b: receiving FA/FB/FC proposal lines from the remote.
///
/// Entered once we have nothing left to send (we sent FF, or the
/// bodies) and the remote begins proposing messages to us.
#[derive(Debug)]
pub struct ReceivingProposals {
    transfer: Transfer,
    rx_proposals: Vec<Result<Proposal, NotAName>>,
    checksum: Checksum,
    sent: Vec<message::Id>,
    tx_queue: Queue,
}

/// Phase 2c: the partner's proposals have been received and the caller
/// decides which to accept.
#[derive(Debug)]
pub struct Deciding {
    transfer: Transfer,
    proposals: Vec<Result<Proposal, NotAName>>,
    tx_queue: Queue,
}

impl Deciding {
    /// What the partner proposed, in order.
    pub fn proposals(&self) -> impl Iterator<Item = &Proposal> {
        self.proposals.iter().flatten()
    }

    /// Answer with the `FS` line and expect bodies for what was accepted.
    pub fn decide(self, dispositions: Vec<Disposition>) -> (Vec<FwdAction>, Transition) {
        let Self { transfer, proposals, tx_queue } = self;
        let mut decided = dispositions.into_iter();
        let answers: Vec<Disposition> = proposals
            .iter()
            .map(|proposal| match proposal {
                Ok(_) => decided.next().unwrap_or(Disposition::Defer),
                Err(NotAName(_)) => Disposition::Reject,
            })
            .collect();
        let fs_line = proposal::encode_fs_line(&answers);
        let mut actions = vec![FwdAction::Send(format!("{fs_line}\r").into_bytes())];
        let accepted: Vec<Proposal> = proposals
            .into_iter()
            .zip(answers)
            .filter(|(_, d)| matches!(d, Disposition::Accept))
            .filter_map(|(p, _)| p.ok())
            .collect();
        if accepted.is_empty() {
            let (mut more, next) = our_turn(transfer, tx_queue);
            actions.append(&mut more);
            return (actions, next);
        }

        let receiving = Receiving { proposals: accepted, index: 0, tx_queue };
        let next = match transfer {
            Transfer::Blocks(bodies) => {
                BinaryPhase::ReceivingBlocks(ReceivingBlocks { bodies, receiving })
            }
            Transfer::Didadit => BinaryPhase::ReceivingDidadit(Box::new(ReceivingDidadit {
                didadit: DidaditSession::new_receiver(bodies::LIMIT),
                receiving,
            })),
        };
        (actions, Transition::Binary(next))
    }
}

/// Phase 3a: sending message bodies via DIDADIT block transfer.
///
/// FBB binary bodies are encoded inline during the FS handling and never
/// reach this phase — `SendingDidadit` exists only for DIDADIT sessions
/// where the sender must exchange ACK/data blocks with the receiver.
#[derive(Debug)]
pub struct SendingDidadit {
    transfer: Transfer,
    tx_queue: Vec<Proposed>,
    dispositions: Vec<Disposition>,
    rest: Queue,
    didadit: DidaditSession,
    didadit_tx_idx: usize,
    sent: Vec<message::Id>,
}

#[derive(Debug)]
struct Receiving {
    proposals: Vec<Proposal>,
    index: usize,
    tx_queue: Queue,
}

/// Phase 3b: receiving message bodies from the remote.
#[derive(Debug)]
pub struct ReceivingBlocks {
    bodies: Bodies,
    receiving: Receiving,
}

#[derive(Debug)]
pub struct ReceivingDidadit {
    didadit: DidaditSession,
    receiving: Receiving,
}

// ---------------------------------------------------------------------------
// Phase enums & transition types
// ---------------------------------------------------------------------------

/// A forward session phase that processes line-oriented input.
#[derive(Debug)]
pub enum LinePhase {
    AwaitingSid(AwaitingSid),
    AwaitingPrompt(AwaitingPrompt),
    AwaitingFs(AwaitingFs),
    ReceivingProposals(ReceivingProposals),
    SendingMbl(SendingMbl),
}

#[derive(Debug)]
pub struct SendingMbl {
    ctrl_z: bool,
    tx_queue: VecDeque<TxEntry>,
    awaiting: Awaiting,
}

#[derive(Debug)]
enum Awaiting {
    Prompt,
    Answer { msg_id: message::Id, text: Vec<u8> },
    Receipt { msg_id: message::Id },
}

impl SendingMbl {
    fn process_line(self, line: &BStr) -> (Vec<FwdAction>, Transition) {
        let prompted = line.trim_ascii_end().ends_with(b">");
        match self.awaiting {
            Awaiting::Answer { msg_id, text } => {
                let (action, awaiting) = if refuses(line) {
                    (FwdAction::MarkRefused { msg_id }, Awaiting::Prompt)
                } else {
                    (FwdAction::Send(text), Awaiting::Receipt { msg_id })
                };
                (vec![action], Self { awaiting, ..self }.into())
            }
            Awaiting::Prompt if prompted => self.send_next(Vec::new()),
            Awaiting::Receipt { msg_id } if prompted => {
                self.send_next(vec![FwdAction::MarkForwarded { msg_id }])
            }
            Awaiting::Prompt | Awaiting::Receipt { .. } => (Vec::new(), self.into()),
        }
    }

    fn send_next(mut self, mut actions: Vec<FwdAction>) -> (Vec<FwdAction>, Transition) {
        let Some(entry) = self.tx_queue.pop_front() else {
            actions.push(FwdAction::Send(b"B\r".to_vec()));
            return (actions, Transition::Done(End::Disconnect));
        };
        actions.push(FwdAction::Send(send_line(&entry.proposal.header)));
        self.awaiting = Awaiting::Answer { msg_id: entry.msg_id, text: self.text(&entry) };
        (actions, self.into())
    }

    fn text(&self, entry: &TxEntry) -> Vec<u8> {
        let mut bytes = entry.title().to_vec();
        bytes.push(b'\r');
        bytes.extend_from_slice(&without_end_marks(&entry.body));
        if !bytes.ends_with(b"\r") && !bytes.ends_with(b"\n") {
            bytes.push(b'\r');
        }
        if self.ctrl_z {
            bytes.push(CTRL_Z);
        } else {
            bytes.extend_from_slice(END_LINE);
            bytes.push(b'\r');
        }
        bytes
    }
}

impl From<SendingMbl> for Transition {
    fn from(phase: SendingMbl) -> Self {
        Self::Line(LinePhase::SendingMbl(phase))
    }
}

fn send_line(header: &proposal::Header) -> Vec<u8> {
    let mut line = format!("S{} ", header.msg_type).into_bytes();
    line.extend_from_slice(&header.to);
    if let Some(at) = &header.at_bbs {
        line.extend_from_slice(b" @ ");
        line.extend_from_slice(at);
    }
    line.extend_from_slice(b" < ");
    line.extend_from_slice(proposal::proposed_from(&header.from));
    line.extend_from_slice(b" $");
    line.extend_from_slice(&header.bid);
    line.push(b'\r');
    line
}

fn refuses(answer: &BStr) -> bool {
    let first_word = answer.split(|octet| !octet.is_ascii_alphanumeric()).next();
    first_word.is_some_and(|word| word.eq_ignore_ascii_case(b"NO"))
}

const CTRL_Z: u8 = 0x1a;
const END_LINE: &[u8] = b"/EX";

fn without_end_marks(body: &[u8]) -> Vec<u8> {
    let body: Vec<u8> = body.iter().copied().filter(|octet| *octet != CTRL_Z).collect();
    let mut text = Vec::with_capacity(body.len());
    for line in body.split_inclusive(|octet| matches!(octet, b'\r' | b'\n')) {
        if line.trim_ascii().eq_ignore_ascii_case(END_LINE) {
            text.push(b'>');
        }
        text.extend_from_slice(line);
    }
    text
}

/// A forward session phase that processes binary (raw byte) input.
#[derive(Debug)]
pub enum BinaryPhase {
    SendingDidadit(Box<SendingDidadit>),
    ReceivingBlocks(ReceivingBlocks),
    ReceivingDidadit(Box<ReceivingDidadit>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Disconnect,
    PartnerDisconnects,
}

/// Outcome of a line-phase processing step.
#[derive(Debug)]
pub enum Transition {
    /// Stay in (or transition to) a line-input phase.
    Line(LinePhase),
    /// Transition to a binary-input phase.
    Binary(BinaryPhase),
    /// The caller must decide the partner's proposals before more input.
    Decide(Deciding),
    /// Session complete — no further input expected.
    Done(End),
}

// ---------------------------------------------------------------------------
// AwaitingSid — construction and SID handling
// ---------------------------------------------------------------------------

impl AwaitingSid {
    /// Create a new outgoing forward session.
    pub fn new_outgoing(partner: &ForwardRemoteConfig, tx_queue: Vec<TxEntry>) -> Self {
        Self {
            our_sid: SidFlags::offered_to(Some(partner)),
            forwarding: partner.forwarding,
            tx_queue: Queue { entries: tx_queue, max_block: partner.max_fbb_block_size },
        }
    }

    fn process_line(mut self, line: &BStr) -> (Vec<FwdAction>, Transition) {
        if let Some(flags) = sid::parse_sid(line) {
            let agreed = if let Some(transfer) = Transfer::agreed(self.our_sid, flags) {
                Agreed::Transfer(transfer)
            } else if let Forwarding::Mbl { ctrl_z } = self.forwarding {
                Agreed::Mbl { ctrl_z }
            } else {
                return (
                    vec![FwdAction::Error(Error::NoCompressedForwarding)],
                    Transition::Done(End::Disconnect),
                );
            };
            let left = self.tx_queue.leave_what_cannot_go_by(&agreed);
            let awaiting =
                AwaitingPrompt { our_sid: self.our_sid, agreed, tx_queue: self.tx_queue };
            (left, Transition::Line(LinePhase::AwaitingPrompt(awaiting)))
        } else {
            // Not a SID — a prompt, an empty line, or anything else; keep waiting for SID.
            (Vec::new(), Transition::Line(LinePhase::AwaitingSid(self)))
        }
    }
}

impl AwaitingPrompt {
    fn process_line(self, line: &BStr) -> (Vec<FwdAction>, Transition) {
        if !line.trim_ascii_end().ends_with(b">") {
            return (Vec::new(), Transition::Line(LinePhase::AwaitingPrompt(self)));
        }
        let mut actions = vec![FwdAction::Send(format!("{}\r", self.our_sid.line()).into_bytes())];
        let (mut turn, next) = match self.agreed {
            Agreed::Transfer(transfer) => our_turn(transfer, self.tx_queue),
            Agreed::Mbl { ctrl_z } => {
                let sending = SendingMbl {
                    ctrl_z,
                    tx_queue: self.tx_queue.entries.into(),
                    awaiting: Awaiting::Prompt,
                };
                sending.send_next(Vec::new())
            }
        };
        actions.append(&mut turn);
        (actions, next)
    }
}

impl LinePhase {
    pub fn answering(
        ours: Offer,
        theirs: SidFlags,
        tx_queue: Vec<TxEntry>,
    ) -> Result<(Vec<FwdAction>, Self), Error> {
        let transfer = Transfer::agreed(ours.sid, theirs).ok_or(Error::NoCompressedForwarding)?;
        let mut queue = Queue { entries: tx_queue, max_block: ours.max_block_size };
        let left = queue.leave_what_cannot_go_by(&Agreed::Transfer(transfer));
        let phase = ReceivingProposals::new(transfer, Vec::new(), queue);
        Ok((left, Self::ReceivingProposals(phase)))
    }
}

// ---------------------------------------------------------------------------
// AwaitingFs — FS response handling
// ---------------------------------------------------------------------------

impl AwaitingFs {
    fn process_line(self, line: &BStr) -> (Vec<FwdAction>, Transition) {
        let Some(mut disps) = proposal::parse_fs_line(line) else {
            // Not an FS line — ignore, stay in AwaitingFs.
            return (Vec::new(), Transition::Line(LinePhase::AwaitingFs(self)));
        };
        // A malformed FS response may hold more dispositions than
        // proposals we sent; only the ones for proposals count.
        disps.truncate(self.batch.len());
        let mut actions: Vec<FwdAction> = self
            .batch
            .iter()
            .zip(&disps)
            .filter(|(_, disp)| matches!(disp, Disposition::Reject))
            .map(|(entry, _)| FwdAction::MarkRefused { msg_id: entry.msg_id })
            .collect();
        let (mut sent, next) = match self.transfer {
            // DIDADIT: start the block transfer session.
            Transfer::Didadit => self.send_didadit(disps),
            // FBB binary send path — bodies are encoded inline.
            Transfer::Blocks(_) => self.send_blocks(&disps),
        };
        actions.append(&mut sent);
        (actions, next)
    }

    fn send_didadit(self, disps: Vec<Disposition>) -> (Vec<FwdAction>, Transition) {
        match find_next_accepted_tx(&disps, 0) {
            Some((first, _)) => {
                SendingDidadit::start(self.transfer, self.batch, disps, first, self.rest)
            }
            None => (Vec::new(), self.partners_turn(Vec::new())),
        }
    }

    fn send_blocks(self, disps: &[Disposition]) -> (Vec<FwdAction>, Transition) {
        let mut actions = Vec::new();
        let mut sent = Vec::new();
        for (entry, disp) in self.batch.iter().zip(disps) {
            let offset = match disp {
                Disposition::Accept => 0,
                Disposition::Restart(off) => *off,
                Disposition::Reject | Disposition::Defer => continue,
            };
            match transfer::encode(&entry.title, &entry.wire, offset) {
                Ok(encoded) => {
                    actions.push(FwdAction::Send(encoded));
                    sent.push(entry.msg_id);
                }
                Err(e) => {
                    actions.push(FwdAction::Error(Error::Encode(e)));
                }
            }
        }
        (actions, self.partners_turn(sent))
    }

    fn partners_turn(self, sent: Vec<message::Id>) -> Transition {
        ReceivingProposals::new(self.transfer, sent, self.rest).into()
    }
}

// ---------------------------------------------------------------------------
// ReceivingProposals — accumulating FA/FB/FC lines
// ---------------------------------------------------------------------------

impl ReceivingProposals {
    /// Begin the partner's turn.  Its first line confirms that it received
    /// the messages in `sent`.  `tx_queue` holds what we still have to
    /// propose when the turn comes back to us.
    fn new(transfer: Transfer, sent: Vec<message::Id>, tx_queue: Queue) -> Self {
        Self { transfer, rx_proposals: Vec::new(), checksum: Checksum::default(), sent, tx_queue }
    }

    fn process_line(mut self, line: &Line) -> (Vec<FwdAction>, Transition) {
        let text = line.text();
        if text.eq_ignore_ascii_case(b"FQ") {
            return (self.confirmed(), Transition::Done(End::Disconnect));
        }
        if text.eq_ignore_ascii_case(b"FF") {
            let mut actions = self.confirmed();
            if self.tx_queue.is_empty() {
                actions.push(FwdAction::Send(b"FQ\r".to_vec()));
                return (actions, Transition::Done(End::PartnerDisconnects));
            }
            let (mut more, next) = propose(self.transfer, self.tx_queue);
            actions.append(&mut more);
            return (actions, next);
        }

        if text.starts_with(b"F>") {
            return match self.checksum.verify(text) {
                Ok(()) => {
                    let actions = self.confirmed();
                    let deciding = Deciding {
                        transfer: self.transfer,
                        proposals: self.rx_proposals,
                        tx_queue: self.tx_queue,
                    };
                    (actions, Transition::Decide(deciding))
                }
                Err(e) => (
                    vec![
                        FwdAction::Send(b"*** the proposal checksum does not match\r".to_vec()),
                        FwdAction::Error(Error::Proposal(e)),
                    ],
                    Transition::Done(End::Disconnect),
                ),
            };
        }

        // Try to parse as a proposal.
        let proposal = match proposal::parse_proposal_line(text) {
            Ok(proposal) => Ok(proposal),
            Err(ProposalError::Name(not_a_name)) => Err(not_a_name),
            Err(ProposalError::InvalidFormat(_)) => return (Vec::new(), self.into()),
            Err(e) => {
                let mut actions = self.confirmed();
                actions.push(FwdAction::Send(b"*** the proposal is malformed\r".to_vec()));
                actions.push(FwdAction::Error(Error::Proposal(e)));
                return (actions, Transition::Done(End::Disconnect));
            }
        };
        self.checksum.add_line(line.octets());
        self.rx_proposals.push(proposal);
        (self.confirmed(), self.into())
    }

    fn confirmed(&mut self) -> Vec<FwdAction> {
        let sent = std::mem::take(&mut self.sent);
        sent.into_iter().map(|msg_id| FwdAction::MarkForwarded { msg_id }).collect()
    }
}

impl From<ReceivingProposals> for Transition {
    fn from(phase: ReceivingProposals) -> Self {
        Self::Line(LinePhase::ReceivingProposals(phase))
    }
}

// ---------------------------------------------------------------------------
// SendingDidadit — DIDADIT send path
// ---------------------------------------------------------------------------

/// Start a DIDADIT sender for `entry` and begin its handshake.
fn sender_for(entry: &Proposed) -> Result<DidaditSession, TooLarge> {
    let info = InfoFields::for_body(
        octets::lossy(entry.proposal.bid()),
        &entry.wire,
        u64::try_from(entry.created.as_second()).ok(),
    )?;
    let mut session = DidaditSession::new_sender(info, entry.wire.clone());
    session.on_connected();
    Ok(session)
}

#[derive(Debug)]
enum Own {
    Store(Vec<u8>),
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leave {
    Finished,
    Failed,
}

/// Drain a `DidaditSession`'s pending actions and translate to `FwdAction`.
fn drive(
    session: &mut DidaditSession,
    side: &'static str,
    fwd: &mut Vec<FwdAction>,
    mut own: impl FnMut(Own, &mut DidaditSession, &mut Vec<FwdAction>) -> Option<Leave>,
) -> Option<Leave> {
    loop {
        let actions = session.drain_actions();
        if actions.is_empty() {
            return None;
        }
        for action in actions {
            let action = match action {
                DidaditAction::Send(bytes) => {
                    fwd.push(FwdAction::Send(bytes));
                    continue;
                }
                DidaditAction::Error(e) => {
                    fwd.push(FwdAction::Error(Error::Didadit { side, reason: e }));
                    return Some(Leave::Failed);
                }
                DidaditAction::Store { body, .. } => Own::Store(body),
                DidaditAction::Complete => Own::Complete,
            };
            if let Some(leave) = own(action, session, fwd) {
                return Some(leave);
            }
        }
    }
}

impl SendingDidadit {
    /// Begin the `SendingDidadit` phase for the accepted proposal at
    /// `first`, which the caller found in `dispositions`.
    fn start(
        transfer: Transfer,
        tx_queue: Vec<Proposed>,
        dispositions: Vec<Disposition>,
        first: usize,
        rest: Queue,
    ) -> (Vec<FwdAction>, Transition) {
        let didadit = match sender_for(&tx_queue[first]) {
            Ok(didadit) => didadit,
            Err(e) => {
                let reason = e.to_string();
                return (
                    vec![FwdAction::Error(Error::Didadit { side: "send", reason })],
                    Transition::Done(End::Disconnect),
                );
            }
        };
        let sending = Self {
            transfer,
            tx_queue,
            dispositions,
            rest,
            didadit,
            didadit_tx_idx: first,
            sent: Vec::new(),
        };
        sending.process_data(&mut Vec::new())
    }

    fn process_data(mut self, buf: &mut Vec<u8>) -> (Vec<FwdAction>, Transition) {
        self.didadit.receive_bytes(&std::mem::take(buf));
        let mut fwd = Vec::new();
        let Self { didadit, tx_queue, dispositions, didadit_tx_idx, sent, .. } = &mut self;
        let left = drive(didadit, "send", &mut fwd, |own, session, fwd| match own {
            Own::Complete => {
                sent.push(tx_queue[*didadit_tx_idx].msg_id);
                // Advance to next accepted message.
                match find_next_accepted_tx(dispositions, *didadit_tx_idx + 1) {
                    Some((next_idx, _)) => {
                        *didadit_tx_idx = next_idx;
                        match sender_for(&tx_queue[next_idx]) {
                            Ok(next) => {
                                *session = next;
                                None
                            }
                            Err(e) => {
                                let reason = e.to_string();
                                fwd.push(FwdAction::Error(Error::Didadit { side: "send", reason }));
                                Some(Leave::Failed)
                            }
                        }
                    }
                    None => Some(Leave::Finished),
                }
            }
            Own::Store(_) => {
                fwd.push(FwdAction::Error(Error::SenderGivenData));
                Some(Leave::Failed)
            }
        });
        match left {
            None => (fwd, Transition::Binary(BinaryPhase::SendingDidadit(Box::new(self)))),
            Some(Leave::Failed) => (fwd, Transition::Done(End::Disconnect)),
            Some(Leave::Finished) => {
                buf.extend_from_slice(&self.didadit.unread());
                (fwd, ReceivingProposals::new(self.transfer, self.sent, self.rest).into())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// ReceivingBlocks, ReceivingDidadit — FBB binary or DIDADIT receive path
// ---------------------------------------------------------------------------

impl Receiving {
    /// Take our turn after receiving the bodies.
    fn our_turn(self, transfer: Transfer) -> (Vec<FwdAction>, Transition) {
        our_turn(transfer, self.tx_queue)
    }
}

impl ReceivingBlocks {
    fn process_data(mut self, buf: &mut Vec<u8>) -> (Vec<FwdAction>, Transition) {
        let mut actions = Vec::new();
        loop {
            let (title, raw_body, consumed) = match transfer::decode(buf) {
                Ok((transfer::Body { title, body: raw_body, .. }, consumed)) => {
                    (title, raw_body, consumed)
                }
                Err(transfer::TransferError::TruncatedFrame) => {
                    return (actions, Transition::Binary(BinaryPhase::ReceivingBlocks(self)));
                }
                Err(e) => {
                    actions.push(FwdAction::Error(Error::Transfer(e)));
                    return (actions, Transition::Done(End::Disconnect));
                }
            };
            buf.drain(..consumed);

            let unpacked = match self.receiving.proposals.get(self.receiving.index) {
                Some(prop) => self.bodies.unpack(prop, title, &raw_body).map_err(Error::Body),
                None => Err(Error::UnexpectedBody),
            };
            match unpacked {
                Ok(deliveries) => {
                    actions.extend(deliveries.into_iter().map(FwdAction::StoreMessage));
                }
                Err(e) => {
                    actions.push(FwdAction::Error(e));
                    return (actions, Transition::Done(End::Disconnect));
                }
            }

            self.receiving.index += 1;
            if self.receiving.index >= self.receiving.proposals.len() {
                let (mut more, next) = self.receiving.our_turn(Transfer::Blocks(self.bodies));
                actions.append(&mut more);
                return (actions, next);
            }
        }
    }
}

impl ReceivingDidadit {
    fn process_data(mut self, data: &[u8]) -> (Vec<FwdAction>, Transition) {
        self.didadit.receive_bytes(data);
        let mut fwd = Vec::new();
        let Self { didadit, receiving } = &mut self;
        let left =
            drive(didadit, "recv", &mut fwd, |own, session, fwd| match own {
                Own::Store(body) => {
                    match &receiving.proposals[receiving.index] {
                        Proposal::Message(prop) => {
                            fwd.push(FwdAction::StoreMessage(prop.header.delivery(
                                prop.header.bid.as_bstr().into(),
                                bytes::Bytes::from(body),
                            )));
                            session.stored();
                        }
                        Proposal::Encapsulated { bid, .. } => {
                            session.not_stored(&format!("encapsulated {bid:?} is not supported"));
                        }
                    }
                    None
                }
                Own::Complete => {
                    receiving.index += 1;
                    if receiving.index >= receiving.proposals.len() {
                        return Some(Leave::Finished);
                    }
                    // Prepare receiver for the next message.
                    *session = DidaditSession::new_receiver(bodies::LIMIT);
                    None
                }
            });
        match left {
            None => (fwd, Transition::Binary(BinaryPhase::ReceivingDidadit(Box::new(self)))),
            Some(Leave::Failed) => (fwd, Transition::Done(End::Disconnect)),
            Some(Leave::Finished) => {
                let (mut more, next) = self.receiving.our_turn(Transfer::Didadit);
                fwd.append(&mut more);
                (fwd, next)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// LinePhase — delegating wrapper
// ---------------------------------------------------------------------------

impl LinePhase {
    /// Process a line of text received from the remote end.
    ///
    /// Consumes the current phase and returns the produced actions
    /// together with the next phase (which may be line, binary, or done).
    pub fn process_line(self, line: &Line) -> (Vec<FwdAction>, Transition) {
        match self {
            Self::AwaitingSid(s) => s.process_line(line.text()),
            Self::AwaitingPrompt(s) => s.process_line(line.text()),
            Self::AwaitingFs(s) => s.process_line(line.text()),
            Self::ReceivingProposals(s) => s.process_line(line),
            Self::SendingMbl(s) => s.process_line(line.text()),
        }
    }
}

// ---------------------------------------------------------------------------
// BinaryPhase — delegating wrapper
// ---------------------------------------------------------------------------

impl BinaryPhase {
    /// Process raw binary data received from the remote end.
    ///
    /// Consumes the current phase and returns the produced actions
    /// together with the outcome (continue or done).
    pub fn process_data(self, buf: &mut Vec<u8>) -> (Vec<FwdAction>, Transition) {
        match self {
            Self::SendingDidadit(s) => s.process_data(buf),
            Self::ReceivingBlocks(r) => r.process_data(buf),
            Self::ReceivingDidadit(r) => {
                let data = std::mem::take(buf);
                r.process_data(&data)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Free helper functions
// ---------------------------------------------------------------------------

/// How many messages a proposal batch holds: FBB sends at most five
/// proposals before the block is closed.
const BATCH: usize = 5;

/// Propose the next batch and wait for the partner's `FS`.  Entries that
/// do not fit in the batch are kept in `AwaitingFs`.
fn propose(transfer: Transfer, mut tx_queue: Queue) -> (Vec<FwdAction>, Transition) {
    let mut batch = Vec::new();
    for entry in tx_queue.next_batch() {
        let bid = entry.proposal.header.bid.as_bstr().to_owned();
        match transfer.propose(entry) {
            Ok(proposed) => batch.push(proposed),
            Err(reason) => {
                return (
                    vec![FwdAction::Error(Error::Compress { bid, reason })],
                    Transition::Done(End::Disconnect),
                );
            }
        }
    }

    let proposals: Vec<Proposal> = batch.iter().map(|e| e.proposal.clone()).collect();
    let (lines, checksum_line) = proposal::encode_proposals(&proposals);
    let mut data = Vec::new();
    for line in lines.iter().chain([&checksum_line]) {
        data.extend_from_slice(line);
        data.push(b'\r');
    }

    let actions = vec![FwdAction::Send(data)];
    (
        actions,
        Transition::Line(LinePhase::AwaitingFs(AwaitingFs { transfer, batch, rest: tx_queue })),
    )
}

/// Take our turn: propose the next batch, or send `FF` if there is
/// nothing to propose and wait for the partner's proposals.
fn our_turn(transfer: Transfer, tx_queue: Queue) -> (Vec<FwdAction>, Transition) {
    if tx_queue.is_empty() {
        let actions = vec![FwdAction::Send(b"FF\r".to_vec())];
        return (actions, ReceivingProposals::new(transfer, Vec::new(), tx_queue).into());
    }
    propose(transfer, tx_queue)
}

/// Find the next accepted (or restarted) TX entry at or after `from`.
fn find_next_accepted_tx(
    dispositions: &[Disposition],
    from: usize,
) -> Option<(usize, &Disposition)> {
    dispositions
        .iter()
        .enumerate()
        .skip(from)
        .find(|(_, d)| matches!(d, Disposition::Accept | Disposition::Restart(_)))
}

#[cfg(test)]
mod tests;
