// SPDX-License-Identifier: ISC

//! Forward session state machine — typestate phases, no I/O.
//!
//! The FBB forwarding session progresses through strictly-sequential
//! phases, each modeled as a separate type.  Line-oriented phases
//! ([`LinePhase`]) accept text via [`LinePhase::process_line`]; binary
//! phases ([`BinaryPhase`]) accept raw bytes via
//! [`BinaryPhase::process_data`].  The type system enforces which
//! input method is valid at each point — callers cannot feed binary
//! data to a line phase or vice versa.
//!
//! All methods consume `self` and return `(Vec<FwdAction>, transition)`
//! where the transition indicates the next phase.  The caller dispatches
//! actions (send data, store message, etc.) and drives the next phase.

use std::collections::VecDeque;

use jiff::Timestamp;

use crate::mail::Delivery;
use crate::mail::fbb::bodies;
use crate::mail::fbb::bodies::Bodies;
use crate::mail::fbb::lzhuf;
use crate::mail::fbb::proposal;
use crate::mail::fbb::proposal::Checksum;
use crate::mail::fbb::proposal::Disposition;
use crate::mail::fbb::proposal::Proposal;
use crate::mail::fbb::sid;
use crate::mail::fbb::sid::SidFlags;

use crate::config::DEFAULT_MAX_FBB_BLOCK_SIZE;
use crate::config::ForwardRemoteConfig;
use crate::config::Forwarding;
use crate::mail::fbb::transfer;
use crate::mail::protocol::didadit::block::InfoFields;
use crate::mail::protocol::didadit::block::TooLarge;
use crate::mail::protocol::didadit::session::Action as DidaditAction;
use crate::mail::protocol::didadit::session::DidaditSession;
use crate::types::message;

// ---------------------------------------------------------------------------
// Actions & TX entry (unchanged)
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
    /// Protocol error.
    Error(Error),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the partner's SID offers no compressed forwarding")]
    NoCompressedForwarding,
    #[error("compressing {bid}: {reason}")]
    Compress { bid: String, reason: lzhuf::Error },
    #[error("encoding a body: {0}")]
    Encode(transfer::TransferError),
    #[error("{0}")]
    Proposal(proposal::ProposalError),
    #[error("DIDADIT {side}: {reason}")]
    Didadit { side: &'static str, reason: String },
    #[error("DIDADIT send: the sender was given data")]
    SenderGivenData,
    #[error("DIDADIT recv: the receiver was asked for data")]
    ReceiverAskedForData,
    #[error("binary transfer: {0}")]
    Transfer(transfer::TransferError),
    #[error("unexpected body data")]
    UnexpectedBody,
    #[error("{0}")]
    Body(bodies::Error),
    #[error("DIDADIT transfer of encapsulated {0} is not supported")]
    EncapsulatedOverDidadit(String),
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
    pub subject: String,
}

impl TxEntry {
    /// The title the transfer header names: the subject, or the BID
    /// when the message has none.
    fn title(&self) -> &str {
        if self.subject.is_empty() {
            return &self.proposal.bid;
        }
        let mut end = self.subject.len().min(transfer::MAX_TITLE_LEN);
        while !self.subject.is_char_boundary(end) {
            end -= 1;
        }
        &self.subject[..end]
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
}

// ---------------------------------------------------------------------------
// Shared context (post-SID negotiation)
// ---------------------------------------------------------------------------

/// Protocol parameters negotiated during SID exchange.
///
/// Created when both SIDs have been parsed, kept through
/// subsequent line-input phases that need the negotiated mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transfer {
    Blocks(Bodies),
    Didadit,
}

#[derive(Debug)]
struct Proposed {
    proposal: Proposal,
    msg_id: message::Id,
    created: Timestamp,
    title: String,
    wire: Vec<u8>,
}

impl Transfer {
    fn propose(self, entry: TxEntry) -> Result<Proposed, lzhuf::Error> {
        let title = entry.title().to_owned();
        let TxEntry { proposal, msg_id, body, created, subject: _ } = entry;
        let (proposal, wire) = match self {
            Self::Blocks(bodies) => bodies.pack(proposal, created, &title, &body)?,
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
    rx_proposals: Vec<Proposal>,
    checksum: Checksum,
    sent: Vec<message::Id>,
    tx_queue: Queue,
}

/// Phase 2c: the partner's proposals are in and the shell decides
/// which to take.
#[derive(Debug)]
pub struct Deciding {
    transfer: Transfer,
    proposals: Vec<Proposal>,
    tx_queue: Queue,
}

impl Deciding {
    /// What the partner proposed, in order.
    pub fn proposals(&self) -> &[Proposal] {
        &self.proposals
    }

    /// Answer with the `FS` line and expect bodies for what was accepted.
    pub fn decide(self, dispositions: Vec<Disposition>) -> (Vec<FwdAction>, Transition) {
        let Self { transfer, proposals, tx_queue } = self;
        let fs_line = proposal::encode_fs_line(&dispositions);
        let mut actions = vec![FwdAction::Send(format!("{fs_line}\r").into_bytes())];
        let accepted: Vec<Proposal> = proposals
            .into_iter()
            .zip(dispositions)
            .filter(|(_, d)| matches!(d, Disposition::Accept))
            .map(|(p, _)| p)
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
                didadit: DidaditSession::new_receiver(),
                body: Vec::new(),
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
    body: Vec<u8>,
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
    sent: Option<message::Id>,
}

impl SendingMbl {
    fn process_line(mut self, line: &str) -> (Vec<FwdAction>, Transition) {
        if !line.trim_end().ends_with('>') {
            return (Vec::new(), Transition::Line(LinePhase::SendingMbl(self)));
        }
        let mut actions: Vec<FwdAction> = self
            .sent
            .take()
            .map(|msg_id| FwdAction::MarkForwarded { msg_id })
            .into_iter()
            .collect();
        let Some(entry) = self.tx_queue.pop_front() else {
            actions.push(FwdAction::Send(b"B\r".to_vec()));
            return (actions, Transition::Done(End::Disconnect));
        };
        actions.push(FwdAction::Send(self.text(&entry)));
        self.sent = Some(entry.msg_id);
        (actions, Transition::Line(LinePhase::SendingMbl(self)))
    }

    fn text(&self, entry: &TxEntry) -> Vec<u8> {
        let mut said = format!("S{}", entry.proposal.msg_type);
        said.push(' ');
        said.push_str(&entry.proposal.to);
        if let Some(at) = &entry.proposal.at_bbs {
            said.push_str(" @ ");
            said.push_str(at);
        }
        said.push('\r');
        if !entry.subject.is_empty() {
            said.push_str(&entry.subject);
            said.push('\r');
        }
        let mut bytes = said.into_bytes();
        bytes.extend_from_slice(&entry.body);
        if self.ctrl_z {
            bytes.push(0x1a);
        } else {
            bytes.extend_from_slice(b"/EX\r");
        }
        bytes
    }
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
    /// The shell must decide the partner's proposals before more input.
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

    fn process_line(self, line: &str) -> (Vec<FwdAction>, Transition) {
        if let Some(flags) = sid::parse_sid(line) {
            // Negotiate DIDADIT — both sides must advertise.
            // DIDADIT and B2 are mutually exclusive; DIDADIT wins.
            let agreed = if flags.didadit && self.our_sid.didadit {
                Agreed::Transfer(Transfer::Didadit)
            } else if let Some(bodies) = self.our_sid.bodies(flags) {
                Agreed::Transfer(Transfer::Blocks(bodies))
            } else if let Forwarding::Mbl { ctrl_z } = self.forwarding {
                Agreed::Mbl { ctrl_z }
            } else {
                return (
                    vec![FwdAction::Error(Error::NoCompressedForwarding)],
                    Transition::Done(End::Disconnect),
                );
            };
            let awaiting =
                AwaitingPrompt { our_sid: self.our_sid, agreed, tx_queue: self.tx_queue };
            (Vec::new(), Transition::Line(LinePhase::AwaitingPrompt(awaiting)))
        } else {
            // Not a SID — a prompt, an empty line, or anything else; keep waiting for SID.
            (Vec::new(), Transition::Line(LinePhase::AwaitingSid(self)))
        }
    }
}

impl AwaitingPrompt {
    fn process_line(self, line: &str) -> (Vec<FwdAction>, Transition) {
        if !line.trim_end().ends_with('>') {
            return (Vec::new(), Transition::Line(LinePhase::AwaitingPrompt(self)));
        }
        let mut actions = vec![FwdAction::Send(format!("{}\r", self.our_sid.line()).into_bytes())];
        let (mut turn, next) = match self.agreed {
            Agreed::Transfer(transfer) => our_turn(transfer, self.tx_queue),
            Agreed::Mbl { ctrl_z } => {
                let sending =
                    SendingMbl { ctrl_z, tx_queue: self.tx_queue.entries.into(), sent: None };
                sending.process_line(line)
            }
        };
        actions.append(&mut turn);
        (actions, next)
    }
}

impl LinePhase {
    pub fn answering(
        ours: SidFlags,
        theirs: SidFlags,
        tx_queue: Vec<TxEntry>,
        partner: Option<&ForwardRemoteConfig>,
    ) -> Result<Self, Error> {
        let transfer = if theirs.didadit && ours.didadit {
            Transfer::Didadit
        } else if let Some(bodies) = ours.bodies(theirs) {
            Transfer::Blocks(bodies)
        } else {
            return Err(Error::NoCompressedForwarding);
        };
        let max_block = partner.map_or(DEFAULT_MAX_FBB_BLOCK_SIZE, |p| p.max_fbb_block_size);
        let queue = Queue { entries: tx_queue, max_block };
        Ok(Self::ReceivingProposals(ReceivingProposals::new(transfer, Vec::new(), queue)))
    }
}

// ---------------------------------------------------------------------------
// AwaitingFs — FS response handling
// ---------------------------------------------------------------------------

impl AwaitingFs {
    fn process_line(self, line: &str) -> (Vec<FwdAction>, Transition) {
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
    /// The partner's turn; its first line is the receipt for `sent`.
    /// `tx_queue` is what we still have to propose when the turn
    /// comes back.
    fn new(transfer: Transfer, sent: Vec<message::Id>, tx_queue: Queue) -> Self {
        Self { transfer, rx_proposals: Vec::new(), checksum: Checksum::default(), sent, tx_queue }
    }

    fn process_line(mut self, line: &str) -> (Vec<FwdAction>, Transition) {
        if line.eq_ignore_ascii_case("FQ") {
            return (self.confirmed(), Transition::Done(End::Disconnect));
        }
        if line.eq_ignore_ascii_case("FF") {
            let mut actions = self.confirmed();
            if self.tx_queue.is_empty() {
                actions.push(FwdAction::Send(b"FQ\r".to_vec()));
                return (actions, Transition::Done(End::PartnerDisconnects));
            }
            let (mut more, next) = propose(self.transfer, self.tx_queue);
            actions.append(&mut more);
            return (actions, next);
        }

        if line.starts_with("F>") {
            return match self.checksum.verify(line) {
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
        match proposal::parse_proposal_line(line) {
            Ok(prop) => {
                self.checksum.add_line(line);
                self.rx_proposals.push(prop);
                (self.confirmed(), self.into())
            }
            Err(proposal::ProposalError::InvalidFormat(_)) => (Vec::new(), self.into()),
            Err(e) => {
                let mut actions = self.confirmed();
                actions.push(FwdAction::Send(b"*** the proposal is malformed\r".to_vec()));
                actions.push(FwdAction::Error(Error::Proposal(e)));
                (actions, Transition::Done(End::Disconnect))
            }
        }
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

/// A DIDADIT sender for `entry`, handshake begun.
fn sender_for(entry: &Proposed) -> Result<DidaditSession, TooLarge> {
    let info = InfoFields::for_body(
        entry.proposal.bid().to_string(),
        &entry.wire,
        u64::try_from(entry.created.as_second()).ok(),
    )?;
    let mut session = DidaditSession::new_sender(info);
    session.on_connected();
    Ok(session)
}

#[derive(Debug)]
enum Own {
    NeedData { offset: u32, length: u32 },
    Sent,
    Data(Vec<u8>),
    Received,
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
                DidaditAction::NeedData { offset, length } => Own::NeedData { offset, length },
                DidaditAction::SendComplete => Own::Sent,
                DidaditAction::DeliverData { data, .. } => Own::Data(data),
                DidaditAction::TransferComplete { .. } => Own::Received,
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
            Own::NeedData { offset, length } => {
                let body = &tx_queue[*didadit_tx_idx].wire;
                let start = usize::try_from(offset).unwrap_or(usize::MAX).min(body.len());
                let end = start.saturating_add(length as usize).min(body.len());
                let chunk = &body[start..end];
                session.provide_data(offset, chunk);
                None
            }
            Own::Sent => {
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
            Own::Data(_) | Own::Received => {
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
    /// The bodies are in; propose what we still have, or hand the
    /// turn back with FF.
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

            let stored = match self.receiving.proposals.get(self.receiving.index) {
                Some(prop) => self
                    .bodies
                    .unpack(prop, title, &raw_body)
                    .map(FwdAction::StoreMessage)
                    .map_err(Error::Body),
                None => Err(Error::UnexpectedBody),
            };
            match stored {
                Ok(stored) => actions.push(stored),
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
        let Self { didadit, body, receiving } = &mut self;
        let left = drive(didadit, "recv", &mut fwd, |own, session, fwd| match own {
            Own::Data(data) => {
                body.extend_from_slice(&data);
                None
            }
            Own::Received => {
                if let Some(proposal) = receiving.proposals.get(receiving.index) {
                    fwd.push(match proposal {
                        Proposal::Message(prop) => FwdAction::StoreMessage(Delivery {
                            msg_type: prop.msg_type,
                            from: prop.from.clone(),
                            dst: prop.dst(),
                            bid: Some(prop.bid.clone()),
                            subject: prop.bid.to_string(),
                            body: bytes::Bytes::from(std::mem::take(body)),
                            attachments: Vec::new(),
                        }),
                        Proposal::Encapsulated { bid, .. } => {
                            FwdAction::Error(Error::EncapsulatedOverDidadit(bid.to_string()))
                        }
                    });
                }
                receiving.index += 1;
                if receiving.index >= receiving.proposals.len() {
                    return Some(Leave::Finished);
                }
                // Prepare receiver for the next message.
                *session = DidaditSession::new_receiver();
                body.clear();
                None
            }
            Own::NeedData { .. } | Own::Sent => {
                fwd.push(FwdAction::Error(Error::ReceiverAskedForData));
                Some(Leave::Failed)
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
    pub fn process_line(self, line: &str) -> (Vec<FwdAction>, Transition) {
        match self {
            Self::AwaitingSid(s) => s.process_line(line),
            Self::AwaitingPrompt(s) => s.process_line(line),
            Self::AwaitingFs(s) => s.process_line(line),
            Self::ReceivingProposals(s) => s.process_line(line),
            Self::SendingMbl(s) => s.process_line(line),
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

/// Our turn with something to send: propose the next batch and wait
/// for the partner's `FS`.  What does not fit waits in `AwaitingFs`.
fn propose(transfer: Transfer, mut tx_queue: Queue) -> (Vec<FwdAction>, Transition) {
    let mut batch = Vec::new();
    for entry in tx_queue.next_batch() {
        let bid = entry.proposal.bid.to_string();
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
    let mut data = String::new();
    for line in lines.iter().chain([&checksum_line]) {
        data.push_str(line);
        data.push('\r');
    }

    let actions = vec![FwdAction::Send(data.into_bytes())];
    (
        actions,
        Transition::Line(LinePhase::AwaitingFs(AwaitingFs { transfer, batch, rest: tx_queue })),
    )
}

/// Our turn: propose the next batch, or say `FF` and take the
/// partner's proposals.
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
