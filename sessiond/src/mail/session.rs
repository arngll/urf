// SPDX-License-Identifier: MIT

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
use crate::mail::fbb::bodies::{self, Bodies};
use crate::mail::fbb::lzhuf;
use crate::mail::fbb::proposal::{self, Checksum, Disposition, Proposal};
use crate::mail::fbb::sid::{self, SidFlags};

use crate::mail::fbb::transfer;
use crate::protocol::didadit::block::InfoFields;
use crate::protocol::didadit::session::{Action as DidaditAction, DidaditSession};
use crate::types::config::{DEFAULT_MAX_FBB_BLOCK_SIZE, ForwardRemoteConfig, Forwarding};
use crate::types::message;

// ---------------------------------------------------------------------------
// Actions & TX entry (unchanged)
// ---------------------------------------------------------------------------

/// Actions produced by the forward session for the caller to handle.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FwdAction {
    /// Send raw data to the remote end.
    Send(Vec<u8>),
    /// Store a received message.
    StoreMessage(Delivery),
    /// Mark a message as forwarded.
    MarkForwarded { msg_id: message::Id },
    /// Protocol error.
    Error(Error),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Error {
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
#[derive(Debug)]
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
/// Created by [`AwaitingSid::new_outgoing`].  The caller should call
/// [`on_connected`](Self::on_connected) to obtain the initial SID send
/// action, then wrap in [`LinePhase`] and feed lines.
#[derive(Debug)]
pub(crate) struct AwaitingSid {
    our_sid: SidFlags,
    forwarding: Forwarding,
    tx_queue: Queue,
}

/// Phase 2a: our proposals have been sent, waiting for the remote's FS
/// (accept/reject) response line.
#[derive(Debug)]
pub(crate) struct AwaitingFs {
    transfer: Transfer,
    batch: Vec<Proposed>,
    rest: Queue,
}

/// Phase 2b: receiving FA/FB/FC proposal lines from the remote.
///
/// Entered once we have nothing left to send (we sent FF, or the
/// bodies) and the remote begins proposing messages to us.
#[derive(Debug)]
pub(crate) struct ReceivingProposals {
    transfer: Transfer,
    rx_proposals: Vec<Proposal>,
    checksum: Checksum,
    sent: Vec<message::Id>,
    tx_queue: Queue,
}

/// Phase 2c: the partner's proposals are in and the shell decides
/// which to take.
#[derive(Debug)]
pub(crate) struct Deciding {
    transfer: Transfer,
    proposals: Vec<Proposal>,
    tx_queue: Queue,
}

impl Deciding {
    /// What the partner proposed, in order.
    pub(crate) fn proposals(&self) -> &[Proposal] {
        &self.proposals
    }

    /// Answer with the `FS` line and expect bodies for what was accepted.
    pub(crate) fn decide(self, dispositions: Vec<Disposition>) -> (Vec<FwdAction>, Transition) {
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
pub(crate) struct SendingDidadit {
    transfer: Transfer,
    tx_queue: Vec<Proposed>,
    dispositions: Vec<Disposition>,
    rest: Queue,
    didadit: DidaditSession,
    didadit_tx_idx: usize,
}

#[derive(Debug)]
struct Receiving {
    proposals: Vec<Proposal>,
    index: usize,
    tx_queue: Queue,
}

/// Phase 3b: receiving message bodies from the remote.
#[derive(Debug)]
pub(crate) struct ReceivingBlocks {
    bodies: Bodies,
    receiving: Receiving,
}

#[derive(Debug)]
pub(crate) struct ReceivingDidadit {
    didadit: DidaditSession,
    body: Vec<u8>,
    receiving: Receiving,
}

// ---------------------------------------------------------------------------
// Phase enums & transition types
// ---------------------------------------------------------------------------

/// A forward session phase that processes line-oriented input.
#[derive(Debug)]
pub(crate) enum LinePhase {
    AwaitingSid(AwaitingSid),
    AwaitingFs(AwaitingFs),
    ReceivingProposals(ReceivingProposals),
    SendingMbl(SendingMbl),
}

#[derive(Debug)]
pub(crate) struct SendingMbl {
    ctrl_z: bool,
    tx_queue: VecDeque<TxEntry>,
}

impl SendingMbl {
    fn process_line(mut self, line: &str) -> (Vec<FwdAction>, Transition) {
        if !line.trim_end().ends_with('>') {
            return (Vec::new(), Transition::Line(LinePhase::SendingMbl(self)));
        }
        let Some(entry) = self.tx_queue.pop_front() else {
            return (vec![FwdAction::Send(b"B\r".to_vec())], Transition::Done(End::Disconnect));
        };
        let mut said = match entry.proposal.msg_type {
            message::Type::Personal => "SP".to_owned(),
            message::Type::Bulletin => "SB".to_owned(),
            message::Type::Traffic => "ST".to_owned(),
        };
        said.push(' ');
        said.push_str(&entry.proposal.to);
        if !entry.proposal.at_bbs.is_empty() {
            said.push_str(" @ ");
            said.push_str(&entry.proposal.at_bbs);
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
        (
            vec![FwdAction::Send(bytes), FwdAction::MarkForwarded { msg_id: entry.msg_id }],
            Transition::Line(LinePhase::SendingMbl(self)),
        )
    }
}

/// A forward session phase that processes binary (raw byte) input.
#[derive(Debug)]
pub(crate) enum BinaryPhase {
    SendingDidadit(Box<SendingDidadit>),
    ReceivingBlocks(ReceivingBlocks),
    ReceivingDidadit(Box<ReceivingDidadit>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    Disconnect,
    PartnerDisconnects,
}

/// Outcome of a line-phase processing step.
#[derive(Debug)]
pub(crate) enum Transition {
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
    pub(crate) fn new_outgoing(partner: &ForwardRemoteConfig, tx_queue: Vec<TxEntry>) -> Self {
        Self {
            our_sid: SidFlags {
                didadit: partner.forwarding == Forwarding::Fbb,
                ..SidFlags::offered_to(Some(partner))
            },
            forwarding: partner.forwarding,
            tx_queue: Queue { entries: tx_queue, max_block: partner.max_fbb_block_size },
        }
    }

    /// Generate the initial SID send action.
    ///
    /// Called once after the L4 connection is established, before
    /// entering the line-processing loop.
    pub(crate) fn on_connected(&self) -> Vec<FwdAction> {
        let sid_str = self.our_sid.line();
        vec![FwdAction::Send(format!("{sid_str}\r").into_bytes())]
    }

    fn process_line(self, line: &str) -> (Vec<FwdAction>, Transition) {
        if let Some(flags) = sid::parse_sid(line) {
            // Negotiate DIDADIT — both sides must advertise.
            // DIDADIT and B2 are mutually exclusive; DIDADIT wins.
            let transfer = if flags.didadit && self.our_sid.didadit {
                Transfer::Didadit
            } else if let Some(bodies) = self.our_sid.bodies(&flags) {
                Transfer::Blocks(bodies)
            } else if let Forwarding::Mbl { ctrl_z } = self.forwarding {
                return (
                    Vec::new(),
                    Transition::Line(LinePhase::SendingMbl(SendingMbl {
                        ctrl_z,
                        tx_queue: self.tx_queue.entries.into(),
                    })),
                );
            } else {
                return (
                    vec![FwdAction::Error(Error::NoCompressedForwarding)],
                    Transition::Done(End::Disconnect),
                );
            };

            our_turn(transfer, self.tx_queue)
        } else {
            // Not a SID — a prompt, an empty line, or anything else; keep waiting for SID.
            (Vec::new(), Transition::Line(LinePhase::AwaitingSid(self)))
        }
    }
}

impl LinePhase {
    pub(crate) fn answering(
        ours: &SidFlags,
        theirs: &SidFlags,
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
        if let Some(mut disps) = proposal::parse_fs_line(line) {
            // DIDADIT: start the block transfer session.
            if self.transfer == Transfer::Didadit {
                // A malformed FS response may hold more dispositions than
                // proposals we sent; only the ones for proposals count.
                disps.truncate(self.batch.len());
                if let Some((first, _)) = find_next_accepted_tx(&disps, 0) {
                    return SendingDidadit::start(
                        self.transfer,
                        self.batch,
                        disps,
                        first,
                        self.rest,
                    );
                }
                return (Vec::new(), self.partners_turn(Vec::new()));
            }

            // FBB binary send path — bodies are encoded inline.
            let mut actions = Vec::new();
            let mut sent = Vec::new();

            for (i, disp) in disps.iter().enumerate() {
                let restart_offset = match disp {
                    Disposition::Accept => Some(0),
                    Disposition::Restart(off) => Some(*off),
                    _ => None,
                };

                if let Some(offset) = restart_offset
                    && let Some(entry) = self.batch.get(i)
                {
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
            }

            (actions, self.partners_turn(sent))
        } else {
            // Not an FS line — ignore, stay in AwaitingFs.
            (Vec::new(), Transition::Line(LinePhase::AwaitingFs(self)))
        }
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
        let mut actions = Vec::new();
        if let Ok(prop) = proposal::parse_proposal_line(line) {
            self.checksum.add_line(line);
            self.rx_proposals.push(prop);
            actions = self.confirmed();
        }

        (actions, Transition::Line(LinePhase::ReceivingProposals(self)))
    }

    fn confirmed(&mut self) -> Vec<FwdAction> {
        let sent = std::mem::take(&mut self.sent);
        sent.into_iter().map(|msg_id| FwdAction::MarkForwarded { msg_id }).collect()
    }
}

impl From<ReceivingProposals> for Transition {
    fn from(phase: ReceivingProposals) -> Self {
        Transition::Line(LinePhase::ReceivingProposals(phase))
    }
}

// ---------------------------------------------------------------------------
// SendingDidadit — DIDADIT send path
// ---------------------------------------------------------------------------

/// A DIDADIT sender for `entry`, handshake begun.
fn sender_for(entry: &Proposed) -> DidaditSession {
    let body = &entry.wire;
    let digest = <md5::Md5 as md5::Digest>::digest(body);
    let md5_hex = format!("{digest:x}");

    let info = InfoFields {
        filename: entry.proposal.bid().to_owned(),
        file_size: body.len() as u64,
        file_md5: md5_hex,
        file_date: u64::try_from(entry.created.as_second()).ok(),
        protocol_version: 1,
    };

    let mut session = DidaditSession::new_sender(info);
    session.on_connected();
    session
}

#[derive(Debug)]
enum Own {
    NeedData { offset: u64, length: u32 },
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
        let didadit = sender_for(&tx_queue[first]);
        let sending =
            Self { transfer, tx_queue, dispositions, rest, didadit, didadit_tx_idx: first };
        sending.process_data(&[])
    }

    fn process_data(mut self, data: &[u8]) -> (Vec<FwdAction>, Transition) {
        self.didadit.receive_bytes(data);
        let mut fwd = Vec::new();
        let Self { didadit, tx_queue, dispositions, didadit_tx_idx, .. } = &mut self;
        let left = drive(didadit, "send", &mut fwd, |own, session, fwd| match own {
            Own::NeedData { offset, length } => {
                let body = &tx_queue[*didadit_tx_idx].wire;
                let start = offset as usize;
                let end = (start + length as usize).min(body.len());
                let chunk = &body[start..end];
                session.provide_data(offset, chunk);
                let info_size = session.info().map(|i| i.file_size).unwrap_or(0);
                if (offset + chunk.len() as u64) >= info_size {
                    session.finish_sending();
                }
                None
            }
            Own::Sent => {
                fwd.push(FwdAction::MarkForwarded { msg_id: tx_queue[*didadit_tx_idx].msg_id });
                // Advance to next accepted message.
                match find_next_accepted_tx(dispositions, *didadit_tx_idx + 1) {
                    Some((next_idx, _)) => {
                        *didadit_tx_idx = next_idx;
                        *session = sender_for(&tx_queue[next_idx]);
                        None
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
                if !self.rest.is_empty() {
                    let (mut more, next) = propose(self.transfer, self.rest);
                    fwd.append(&mut more);
                    return (fwd, next);
                }
                fwd.push(FwdAction::Send(b"FQ\r".to_vec()));
                (fwd, Transition::Done(End::PartnerDisconnects))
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
                            to: prop.to.clone(),
                            at_bbs: prop.at_bbs.clone(),
                            bid: prop.bid.clone(),
                            subject: prop.bid.clone(),
                            body: bytes::Bytes::from(std::mem::take(body)),
                            attachments: Vec::new(),
                        }),
                        Proposal::Encapsulated { bid, .. } => {
                            FwdAction::Error(Error::EncapsulatedOverDidadit(bid.clone()))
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
    pub(crate) fn process_line(self, line: &str) -> (Vec<FwdAction>, Transition) {
        match self {
            Self::AwaitingSid(s) => s.process_line(line),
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
    pub(crate) fn process_data(self, buf: &mut Vec<u8>) -> (Vec<FwdAction>, Transition) {
        match self {
            Self::SendingDidadit(s) => {
                let data = std::mem::take(buf);
                s.process_data(&data)
            }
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
        let bid = entry.proposal.bid.clone();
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
mod tests {
    use super::*;
    use crate::mail::fbb::b2;
    use crate::mail::fbb::lzhuf;
    use crate::mail::fbb::proposal::{Kind, Message};

    fn fbb() -> SidFlags {
        sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap()
    }

    fn answering(tx_queue: Vec<TxEntry>) -> LinePhase {
        let ours = SidFlags::offered_to(Some(&partner()));
        LinePhase::answering(&ours, &fbb(), tx_queue, Some(&partner())).unwrap()
    }

    fn their_proposal(bid: &str, size: usize) -> Vec<String> {
        let proposal = Proposal::Message(proposal::Message {
            format: Kind::Binary,
            msg_type: message::Type::Personal,
            from: "VK2DOT".into(),
            to: "N7LEM".into(),
            at_bbs: "NOAM".into(),
            bid: bid.into(),
            size,
        });
        let (lines, trailer) = proposal::encode_proposals(&[proposal]);
        lines.into_iter().chain([trailer]).collect()
    }

    #[test]
    fn the_answering_side_takes_the_partners_mail_then_proposes_its_own() {
        let entry = || make_tx_entry(message::Id(7), "VK2DOT", "OURS", b"ours");
        let mut phase = answering(vec![entry()]);
        let mut next = None;
        for line in their_proposal("THEIRS", 4) {
            let (actions, after) = step_line(phase, &line);
            assert_eq!(actions, vec![], "the caller proposes first; we say nothing");
            match after {
                Transition::Line(lp) => phase = lp,
                other => {
                    next = Some(other);
                    break;
                }
            }
        }
        let (actions, next) = expect_decide(next.expect("the trailer asks for a decision"))
            .decide(vec![Disposition::Accept]);
        assert_eq!(actions, vec![FwdAction::Send(b"FS +\r".to_vec())]);
        let Transition::Binary(receiving) = next else { panic!("{next:?}") };

        let mut body =
            transfer::encode("Hi", &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(), 0)
                .unwrap();
        let (actions, next) = receiving.process_data(&mut body);
        assert_eq!(actions, vec![stored("THEIRS", "Hi", b"body"), proposed(&[entry()])]);
        let af = awaiting_fs(next);
        let ours = transfer::encode(&af.batch[0].title, &af.batch[0].wire, 0).unwrap();

        let (actions, next) = step_line(LinePhase::AwaitingFs(af), "FS +");
        assert_eq!(actions, vec![FwdAction::Send(ours)]);
        let (actions, next) = step_line(expect_line(next), "FF");
        assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(7) }, fq()]);
        expect_done(next, End::PartnerDisconnects);
    }

    #[test]
    fn a_partner_with_nothing_to_propose_hears_our_proposals_or_fq() {
        let entry = || make_tx_entry(message::Id(7), "VK2DOT", "OURS", b"ours");
        let (actions, next) = step_line(answering(vec![entry()]), "FF");
        assert_eq!(actions, vec![proposed(&[entry()])]);
        assert!(matches!(next, Transition::Line(LinePhase::AwaitingFs(_))), "{next:?}");

        let (actions, next) = step_line(answering(vec![]), "FF");
        assert_eq!(actions, vec![fq()]);
        expect_done(next, End::PartnerDisconnects);

        let (actions, next) = step_line(answering(vec![]), "FQ");
        assert_eq!(actions, vec![]);
        expect_done(next, End::Disconnect);
    }

    #[test]
    fn a_caller_whose_sid_offers_no_compression_is_refused_before_it_proposes() {
        let theirs = sid::parse_sid("[OLD-1.0-FH$]").unwrap();
        let refused = LinePhase::answering(&SidFlags::offered_to(None), &theirs, vec![], None);
        assert_eq!(refused.unwrap_err(), Error::NoCompressedForwarding);
    }

    fn make_tx_entry(msg_id: message::Id, to: &str, bid: &str, body: &[u8]) -> TxEntry {
        TxEntry {
            proposal: proposal::Message {
                format: Kind::Binary,
                msg_type: message::Type::Personal,
                from: "N7LEM".into(),
                to: to.into(),
                at_bbs: "NOAM".into(),
                bid: bid.into(),
                size: body.len(),
            },
            msg_id,
            body: body.to_vec(),
            created: Timestamp::from_second(1_700_000_000).unwrap(),
            subject: String::new(),
        }
    }

    /// Drive a `LinePhase` with a single line, returning (actions, transition).
    fn step_line(phase: LinePhase, line: &str) -> (Vec<FwdAction>, Transition) {
        phase.process_line(line)
    }

    /// Assert that a transition is a `LinePhase` and return it.
    /// Accept every proposal the partner made.
    fn accept_all(transition: Transition) -> Transition {
        let deciding = expect_decide(transition);
        let n = deciding.proposals().len();
        deciding.decide(vec![Disposition::Accept; n]).1
    }

    fn expect_decide(transition: Transition) -> Deciding {
        match transition {
            Transition::Decide(d) => d,
            other => panic!("expected Decide, got {other:?}"),
        }
    }

    fn expect_line_ref(transition: &Transition) -> &LinePhase {
        match transition {
            Transition::Line(lp) => lp,
            other => panic!("expected Line, got {other:?}"),
        }
    }

    fn expect_line(transition: Transition) -> LinePhase {
        match transition {
            Transition::Line(lp) => lp,
            other => panic!("expected Line phase, got {other:?}"),
        }
    }

    /// Assert that a transition is `Done`.
    fn expect_done(transition: Transition, end: End) {
        assert!(
            matches!(transition, Transition::Done(e) if e == end),
            "expected Done({end:?}), got {transition:?}"
        );
    }

    fn w1aw() -> ForwardRemoteConfig {
        ForwardRemoteConfig::new(crate::types::station::Id::parse("W1AW").unwrap())
    }

    fn partner() -> ForwardRemoteConfig {
        ForwardRemoteConfig { allow_b1: true, allow_b2: true, ..w1aw() }
    }

    #[test]
    fn a_forward_session_offers_what_the_partners_block_allows_and_didadit() {
        let partner = ForwardRemoteConfig { allow_b1: true, ..w1aw() };
        let actions = AwaitingSid::new_outgoing(&partner, vec![]).on_connected();
        let sid = format!("[noded-{}-FHB1D$]\r", env!("CARGO_PKG_VERSION"));
        assert_eq!(actions, vec![FwdAction::Send(sid.into_bytes())]);
    }

    fn after_fs(entries: Vec<TxEntry>, fs: &str) -> (Vec<FwdAction>, Transition) {
        let session = AwaitingSid::new_outgoing(&partner(), entries);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        step_line(expect_line(next), fs)
    }

    fn fq() -> FwdAction {
        FwdAction::Send(b"FQ\r".to_vec())
    }

    // --- SID exchange ---

    fn our_sid() -> FwdAction {
        FwdAction::Send(format!("[noded-{}-FHB12D$]\r", env!("CARGO_PKG_VERSION")).into_bytes())
    }

    #[test]
    fn on_connected_sends_sid() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        assert_eq!(session.on_connected(), vec![our_sid()]);
    }

    #[test]
    fn sid_exchange_empty_queue() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        session.on_connected();

        let phase = LinePhase::AwaitingSid(session);
        let (actions, next) = step_line(phase, "[FBB-7.0.10-FHB$]");
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            FwdAction::Send(data) => {
                assert_eq!(&data[..], b"FF\r");
            }
            _ => panic!("expected Send(FF)"),
        }
        assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
    }

    #[test]
    fn sid_exchange_with_proposals() {
        let entry = || make_tx_entry(message::Id(1), "VK2DOT", "BID123", b"Hello world");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry()]);
        session.on_connected();

        let phase = LinePhase::AwaitingSid(session);
        let (actions, next) = step_line(phase, "[FBB-7.0.10-FHB$]");
        assert_eq!(actions, vec![proposed(&[entry()])]);
        assert!(matches!(next, Transition::Line(LinePhase::AwaitingFs(_))));
    }

    // --- FS response ---

    #[test]
    fn the_partners_next_line_after_the_bodies_confirms_them() {
        let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
        let (actions, next) = after_fs(vec![entry], "FS +");
        let body = transfer::encode(
            "BID123",
            &lzhuf::compress(b"Hello world", lzhuf::Framing::B0).unwrap(),
            0,
        )
        .unwrap();
        assert_eq!(actions, vec![FwdAction::Send(body)]);
        let receiving = expect_line(next);
        assert!(matches!(receiving, LinePhase::ReceivingProposals(_)));

        let (actions, next) = step_line(receiving, "FF");
        assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(42) }, fq()]);
        expect_done(next, End::PartnerDisconnects);
    }

    #[test]
    fn a_partner_asking_for_a_restart_is_sent_the_body_from_there() {
        let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
        let (actions, _) = after_fs(vec![entry], "FS !3");
        let wire = lzhuf::compress(b"Hello world", lzhuf::Framing::B0).unwrap();
        let body = transfer::encode("BID123", &wire, 3).unwrap();
        assert_eq!(actions, vec![FwdAction::Send(body)]);
    }

    #[test]
    fn a_partner_that_quits_after_the_bodies_confirms_them_and_we_hang_up() {
        let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
        let (_, next) = after_fs(vec![entry], "FS +");

        let (actions, next) = step_line(expect_line(next), "FQ");
        assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(42) }]);
        expect_done(next, End::Disconnect);
    }

    #[test]
    fn a_partner_that_proposes_after_the_bodies_confirms_them() {
        let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
        let (_, next) = after_fs(vec![entry], "FS +");

        let (actions, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID456 100");
        assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(42) }]);
        assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
    }

    #[test]
    fn a_rejected_message_is_neither_sent_nor_confirmed() {
        let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello");
        let (actions, next) = after_fs(vec![entry], "FS -");
        assert_eq!(actions, vec![]);

        let (actions, next) = step_line(expect_line(next), "FF");
        assert_eq!(actions, vec![fq()]);
        expect_done(next, End::PartnerDisconnects);
    }

    #[test]
    fn only_the_accepted_message_goes_out_and_is_confirmed() {
        let e1 = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"msg1");
        let e2 = make_tx_entry(message::Id(2), "W1AW", "BID2", b"msg2");
        let (actions, next) = after_fs(vec![e1, e2], "FS +-");
        let body =
            transfer::encode("BID1", &lzhuf::compress(b"msg1", lzhuf::Framing::B0).unwrap(), 0)
                .unwrap();
        assert_eq!(actions, vec![FwdAction::Send(body)]);

        let (actions, next) = step_line(expect_line(next), "FF");
        assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(1) }, fq()]);
        expect_done(next, End::PartnerDisconnects);
    }

    // --- Receiving proposals ---

    #[test]
    fn ff_with_nothing_to_send_is_answered_with_fq_and_the_partner_hangs_up() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

        let (actions, next) = step_line(expect_line(next), "FF");
        assert_eq!(actions, vec![fq()]);
        expect_done(next, End::PartnerDisconnects);
    }

    #[test]
    fn the_partners_fq_ends_the_session_and_we_hang_up() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

        let (actions, next) = step_line(expect_line(next), "FQ");
        assert_eq!(actions, vec![]);
        expect_done(next, End::Disconnect);
    }

    #[test]
    fn the_last_reverse_body_hands_the_turn_back_with_ff() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID456 11");
        let next = accept_all(step_line(expect_line(next), "F>").1);
        let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };

        let body = transfer::encode(
            "BID456",
            &lzhuf::compress(b"Hello world", lzhuf::Framing::B0).unwrap(),
            0,
        )
        .unwrap();
        let (actions, outcome) = receiving.process_data(&mut body.to_vec());
        assert_eq!(
            actions,
            vec![
                FwdAction::StoreMessage(Delivery {
                    msg_type: message::Type::Personal,
                    from: "VK2DOT".into(),
                    to: "N7LEM".into(),
                    at_bbs: "NOAM".into(),
                    bid: "BID456".into(),
                    subject: "BID456".into(),
                    body: bytes::Bytes::from_static(b"Hello world"),
                    attachments: vec![],
                }),
                FwdAction::Send(b"FF\r".to_vec()),
            ]
        );
        assert!(matches!(outcome, Transition::Line(LinePhase::ReceivingProposals(_))));
    }

    #[test]
    fn ignore_prompt_lines_in_sid_state() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        session.on_connected();

        let phase = LinePhase::AwaitingSid(session);
        let (actions, next) = step_line(phase, "");
        assert!(actions.is_empty());
        assert!(matches!(next, Transition::Line(LinePhase::AwaitingSid(_))));

        let phase = expect_line(next);
        let (actions, next) = step_line(phase, ">");
        assert!(actions.is_empty());
        assert!(matches!(next, Transition::Line(LinePhase::AwaitingSid(_))));
    }

    // --- B2 (Winlink) ---

    fn awaiting_fs(transition: Transition) -> AwaitingFs {
        match transition {
            Transition::Line(LinePhase::AwaitingFs(af)) => af,
            other => panic!("expected AwaitingFs, got {other:?}"),
        }
    }

    #[test]
    fn b2_negotiation_both_support() {
        let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        session.on_connected();

        let (actions, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
        let af = awaiting_fs(next);
        assert_eq!(af.transfer, Transfer::Blocks(Bodies::B2));
        assert!(
            matches!(af.batch[0].proposal, Proposal::Encapsulated { .. }),
            "{:?}",
            af.batch[0].proposal
        );
        assert_eq!(actions, vec![proposals_of(&af.batch)]);
    }

    #[test]
    fn b2_negotiation_remote_no_b2() {
        let entry = || make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry()]);
        session.on_connected();

        let (actions, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        assert_eq!(awaiting_fs(next).transfer, Transfer::Blocks(Bodies::B0));
        assert_eq!(actions, vec![proposed(&[entry()])]);
    }

    #[test]
    fn b2_fc_proposal_has_compressed_size() {
        let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello World test message");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
        match next {
            Transition::Line(LinePhase::AwaitingFs(af)) => {
                assert!(matches!(
                    &af.batch[0].proposal,
                    Proposal::Encapsulated { bid, compressed_size, .. }
                        if bid == "BID1" && *compressed_size == af.batch[0].wire.len()
                ));
            }
            _ => panic!("expected AwaitingFs"),
        }
    }

    #[test]
    fn b2_fs_accept_sends_compressed_body() {
        let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID1", b"Hello B2 message");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
        let af = awaiting_fs(next);
        let body = transfer::encode(&af.batch[0].title, &af.batch[0].wire, 0).unwrap();

        let (actions, next) = step_line(LinePhase::AwaitingFs(af), "FS +");
        assert_eq!(actions, vec![FwdAction::Send(body)]);

        let (actions, next) = step_line(expect_line(next), "FF");
        assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(42) }, fq()]);
        expect_done(next, End::PartnerDisconnects);
    }

    #[test]
    fn b2_receive_fc_proposal() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
        let rx = expect_line(next);

        let (actions, next) = step_line(rx, "FC EM BID_REMOTE 5000 1234 0");
        assert!(actions.is_empty());
        match next {
            Transition::Line(LinePhase::ReceivingProposals(ref rp)) => {
                assert_eq!(rp.rx_proposals.len(), 1);
                assert_eq!(
                    rp.rx_proposals[0],
                    Proposal::Encapsulated {
                        bid: "BID_REMOTE".into(),
                        size: 5000,
                        compressed_size: 1234
                    }
                );
            }
            _ => panic!("expected ReceivingProposals"),
        }
    }

    #[test]
    fn b2_receive_decompress_and_extract() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
        let rx = expect_line(next);

        let (_, next) = step_line(rx, "FC EM BID_RX 100 50 0");
        let rx = expect_line(next);
        let next = accept_all(step_line(rx, "F>").1);
        let binary_phase = match next {
            Transition::Binary(bp) => bp,
            _ => panic!("expected Binary phase"),
        };

        // Build a B2 EM container, compress it, then binary-frame it.
        let em_container = b2::Em {
            mid: "BID_RX".into(),
            date: "2024/01/15 14:30".into(),
            msg_type: message::Type::Personal,
            from: "W1AW".into(),
            to: "N7LEM".into(),
            subject: "Test B2 Message".into(),
            mbo: "RELAY".into(),
            body: b"Hello".to_vec(),
            files: Vec::new(),
        }
        .encode();
        let compressed = lzhuf::compress(&em_container, lzhuf::Framing::B1).unwrap();
        let framed = transfer::encode("BID_RX", &compressed, 0).unwrap();

        let (actions, outcome) = binary_phase.process_data(&mut framed.to_vec());

        assert_eq!(actions.len(), 2);
        match &actions[0] {
            FwdAction::StoreMessage(Delivery {
                msg_type, from, to, bid, subject, body, ..
            }) => {
                assert_eq!(*msg_type, message::Type::Personal);
                assert_eq!(from, "W1AW");
                assert_eq!(to, "N7LEM");
                assert_eq!(bid, "BID_RX");
                assert_eq!(subject, "Test B2 Message");
                assert_eq!(body, "Hello");
            }
            other => panic!("expected StoreMessage, got {:?}", other),
        }
        assert_eq!(actions[1], FwdAction::Send(b"FF\r".to_vec()));
        assert!(matches!(outcome, Transition::Line(LinePhase::ReceivingProposals(_))));
    }

    #[test]
    fn a_received_body_is_the_proposals_message_with_the_title_as_its_subject() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        let rx = expect_line(next);

        let (_, next) = step_line(rx, "FB P VK2DOT NOAM N7LEM BID456 100 50");
        let rx = expect_line(next);
        let next = accept_all(step_line(rx, "F>").1);
        let binary_phase = match next {
            Transition::Binary(bp) => bp,
            _ => panic!("expected Binary phase"),
        };

        let framed = transfer::encode(
            "Fifth try",
            &lzhuf::compress(b"plain body", lzhuf::Framing::B0).unwrap(),
            0,
        )
        .unwrap();
        let (actions, _) = binary_phase.process_data(&mut framed.to_vec());

        assert_eq!(
            actions[0],
            FwdAction::StoreMessage(Delivery {
                msg_type: message::Type::Personal,
                from: "VK2DOT".into(),
                to: "N7LEM".into(),
                at_bbs: "NOAM".into(),
                bid: "BID456".into(),
                subject: "Fifth try".into(),
                body: bytes::Bytes::from_static(b"plain body"),
                attachments: Vec::new(),
            })
        );
    }

    /// The receive phase after one proposal for `bid`, accepted.
    fn receiving_one(bid: &str) -> BinaryPhase {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        let line = format!("FB P VK2DOT NOAM N7LEM {bid} 4 0");
        let (_, next) = step_line(expect_line(next), &line);
        let next = accept_all(step_line(expect_line(next), "F>").1);
        let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
        receiving
    }

    fn stored(bid: &str, subject: &str, body: &[u8]) -> FwdAction {
        FwdAction::StoreMessage(Delivery {
            msg_type: message::Type::Personal,
            from: "VK2DOT".into(),
            to: "N7LEM".into(),
            at_bbs: "NOAM".into(),
            bid: bid.into(),
            subject: subject.into(),
            body: bytes::Bytes::copy_from_slice(body),
            attachments: Vec::new(),
        })
    }

    #[test]
    fn a_b1_partner_is_sent_the_body_compressed_behind_its_crc() {
        let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[BPQ-6.0.24.1-B1FHM$]");
        let (actions, _) = step_line(expect_line(next), "FS +");
        let compressed = lzhuf::compress(b"Hello world", lzhuf::Framing::B1).unwrap();
        let body = transfer::encode("BID123", &compressed, 0).unwrap();
        assert_eq!(actions, vec![FwdAction::Send(body)]);
    }

    #[test]
    fn a_b0_partners_compressed_body_is_stored_as_it_was_written() {
        let receiving = receiving_one("BID9");
        let compressed = lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap();
        let framed = transfer::encode("Hi", &compressed, 0).unwrap();
        let (actions, _) = receiving.process_data(&mut framed.to_vec());
        assert_eq!(actions[0], stored("BID9", "Hi", b"body"));
    }

    #[test]
    fn a_partner_whose_sid_offers_no_compression_is_refused() {
        let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        let (actions, next) = step_line(LinePhase::AwaitingSid(session), "[OLD-1.0-FH$]");
        assert_eq!(actions, vec![FwdAction::Error(Error::NoCompressedForwarding)]);
        expect_done(next, End::Disconnect);
    }

    #[test]
    fn a_b2_partner_is_offered_the_message_as_lzhuf_behind_a_crc() {
        let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello World test message");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
        let Transition::Line(LinePhase::AwaitingFs(offered)) = next else {
            panic!("expected AwaitingFs, got {next:?}")
        };
        let compressed = &offered.batch[0].wire;
        let Proposal::Encapsulated { compressed_size, .. } = &offered.batch[0].proposal else {
            panic!("expected an FC proposal, got {:?}", offered.batch[0].proposal)
        };
        assert_eq!(*compressed_size, compressed.len());
        let em = lzhuf::decompress(compressed, lzhuf::Framing::B1, 1 << 20).unwrap();
        assert_eq!(b2::Em::parse(&em).unwrap().body, b"Hello World test message");
    }

    #[test]
    fn the_partners_proposals_are_decided_by_the_shell() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID1 3 0");
        let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID2 3 0");
        let (actions, next) = step_line(expect_line(next), "F>");
        assert!(actions.is_empty());
        let deciding = expect_decide(next);
        assert_eq!(
            deciding.proposals().iter().map(Proposal::bid).collect::<Vec<_>>(),
            ["BID1", "BID2"]
        );

        let (actions, next) = deciding.decide(vec![Disposition::Reject, Disposition::Accept]);

        assert_eq!(actions, vec![FwdAction::Send(b"FS -+\r".to_vec())]);
        let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
        let mut buf =
            transfer::encode("Two", &lzhuf::compress(b"two", lzhuf::Framing::B0).unwrap(), 0)
                .unwrap();
        let (actions, next) = receiving.process_data(&mut buf);
        assert_eq!(actions, vec![stored("BID2", "Two", b"two"), FwdAction::Send(b"FF\r".to_vec())]);
        assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
    }

    #[test]
    fn rejecting_every_proposal_hands_the_turn_back() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID1 3 0");
        let (_, next) = step_line(expect_line(next), "F>");

        let (actions, next) = expect_decide(next).decide(vec![Disposition::Reject]);

        assert_eq!(
            actions,
            vec![FwdAction::Send(b"FS -\r".to_vec()), FwdAction::Send(b"FF\r".to_vec())]
        );
        assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
    }

    #[test]
    fn the_partners_checksum_trailer_is_checked() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID456 4 0");

        let (actions, next) = step_line(expect_line(next), "F> 21");

        assert!(actions.is_empty());
        expect_decide(next);
    }

    #[test]
    fn a_wrong_proposal_checksum_ends_the_session() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID456 4 0");

        let (actions, next) = step_line(expect_line(next), "F> 00");

        assert_eq!(
            actions,
            vec![
                FwdAction::Send(b"*** the proposal checksum does not match\r".to_vec()),
                FwdAction::Error(Error::Proposal(proposal::ProposalError::ChecksumMismatch {
                    sum: 0xDF,
                    trailer: 0x00
                })),
            ]
        );
        expect_done(next, End::Disconnect);
    }

    #[test]
    fn bytes_after_the_last_body_are_left_for_the_line_phase() {
        let receiving = receiving_one("BID456");
        let mut buf = transfer::encode(
            "Fifth try",
            &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(),
            0,
        )
        .unwrap();
        buf.extend_from_slice(b"FF\r");

        let (actions, next) = receiving.process_data(&mut buf);

        assert_eq!(
            actions,
            vec![stored("BID456", "Fifth try", b"body"), FwdAction::Send(b"FF\r".to_vec())]
        );
        assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
        assert_eq!(buf, b"FF\r");
    }

    #[test]
    fn two_bodies_in_one_chunk_are_both_stored() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID1 3 0");
        let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID2 3 0");
        let next = accept_all(step_line(expect_line(next), "F>").1);
        let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
        let mut buf =
            transfer::encode("One", &lzhuf::compress(b"one", lzhuf::Framing::B0).unwrap(), 0)
                .unwrap();
        buf.extend(
            transfer::encode("Two", &lzhuf::compress(b"two", lzhuf::Framing::B0).unwrap(), 0)
                .unwrap(),
        );

        let (actions, next) = receiving.process_data(&mut buf);

        assert_eq!(
            actions,
            vec![
                stored("BID1", "One", b"one"),
                stored("BID2", "Two", b"two"),
                FwdAction::Send(b"FF\r".to_vec())
            ]
        );
        assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
        assert!(buf.is_empty());
    }

    #[test]
    fn a_partial_body_stays_in_the_buffer_until_the_rest_arrives() {
        let receiving = receiving_one("BID456");
        let frame = transfer::encode(
            "Fifth try",
            &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(),
            0,
        )
        .unwrap();
        let (head, tail) = frame.split_at(frame.len() / 2);
        let mut buf = head.to_vec();

        let (actions, next) = receiving.process_data(&mut buf);
        assert!(actions.is_empty());
        assert_eq!(buf, head);
        let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };

        buf.extend_from_slice(tail);
        let (actions, _) = receiving.process_data(&mut buf);
        assert_eq!(
            actions,
            vec![stored("BID456", "Fifth try", b"body"), FwdAction::Send(b"FF\r".to_vec())]
        );
        assert!(buf.is_empty());
    }

    fn sized(sizes: &[usize]) -> Vec<TxEntry> {
        (1..)
            .zip(sizes)
            .map(|(i, &n)| {
                make_tx_entry(message::Id(i), "VK2DOT", &format!("B{i}"), &vec![b'x'; n])
            })
            .collect()
    }

    fn entries(n: u32) -> Vec<TxEntry> {
        (1..=n)
            .map(|i| make_tx_entry(message::Id(i), "VK2DOT", &format!("B{i}"), b"body"))
            .collect()
    }

    /// The proposal lines and trailer for `entries`, as sent.
    fn proposed(entries: &[TxEntry]) -> FwdAction {
        let proposals: Vec<Proposal> =
            entries.iter().map(|e| Proposal::Message(e.proposal.clone())).collect();
        proposal_lines(&proposals)
    }

    fn proposals_of(batch: &[Proposed]) -> FwdAction {
        let proposals: Vec<Proposal> = batch.iter().map(|p| p.proposal.clone()).collect();
        proposal_lines(&proposals)
    }

    fn proposal_lines(proposals: &[Proposal]) -> FwdAction {
        let (lines, trailer) = proposal::encode_proposals(proposals);
        let mut data = String::new();
        for line in lines.iter().chain([&trailer]) {
            data.push_str(line);
            data.push('\r');
        }
        FwdAction::Send(data.into_bytes())
    }

    fn marked(ids: std::ops::RangeInclusive<u32>) -> Vec<FwdAction> {
        ids.map(|i| FwdAction::MarkForwarded { msg_id: message::Id(i) }).collect()
    }

    fn sends(actions: &[FwdAction]) -> usize {
        actions.iter().filter(|a| matches!(a, FwdAction::Send(_))).count()
    }

    #[test]
    fn a_batch_ends_with_the_message_that_takes_it_past_the_block_size() {
        let all = sized(&[6, 6, 6]);
        let session = AwaitingSid::new_outgoing(
            &ForwardRemoteConfig { max_fbb_block_size: 10, ..partner() },
            sized(&[6, 6, 6]),
        );

        let (actions, _) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

        assert_eq!(actions, vec![proposed(&all[..2])]);
    }

    #[test]
    fn a_message_larger_than_the_block_size_is_proposed_alone() {
        let all = sized(&[20, 1]);
        let session = AwaitingSid::new_outgoing(
            &ForwardRemoteConfig { max_fbb_block_size: 10, ..partner() },
            sized(&[20, 1]),
        );

        let (actions, _) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

        assert_eq!(actions, vec![proposed(&all[..1])]);
    }

    #[test]
    fn five_messages_are_proposed_at_once_and_the_rest_after_the_partners_ff() {
        let all = entries(7);
        let session = AwaitingSid::new_outgoing(&partner(), entries(7));

        let (actions, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        assert_eq!(actions, vec![proposed(&all[..5])]);
        let LinePhase::AwaitingFs(_) = &expect_line_ref(&next) else { panic!("{next:?}") };

        let (actions, next) = step_line(expect_line(next), "FS +++++");
        assert_eq!(sends(&actions), 5);

        let (actions, next) = step_line(expect_line(next), "FF");
        let mut expected = marked(1..=5);
        expected.push(proposed(&all[5..]));
        assert_eq!(actions, expected);

        let (actions, next) = step_line(expect_line(next), "FS ++");
        assert_eq!(sends(&actions), 2);

        let (actions, next) = step_line(expect_line(next), "FF");
        let mut expected = marked(6..=7);
        expected.push(fq());
        assert_eq!(actions, expected);
        expect_done(next, End::PartnerDisconnects);
    }

    #[test]
    fn after_the_partners_bodies_our_turn_is_the_next_batch() {
        let all = entries(6);
        let session = AwaitingSid::new_outgoing(&partner(), entries(6));
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        let (_, next) = step_line(expect_line(next), "FS +++++");

        let (actions, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BIDX 4 0");
        assert_eq!(actions, marked(1..=5));
        let (_, next) = step_line(expect_line(next), "F>");
        let (_, next) = expect_decide(next).decide(vec![Disposition::Accept]);
        let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
        let mut buf =
            transfer::encode("X", &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(), 0)
                .unwrap();

        let (actions, next) = receiving.process_data(&mut buf);

        assert_eq!(actions, vec![stored("BIDX", "X", b"body"), proposed(&all[5..])]);
        let LinePhase::AwaitingFs(_) = &expect_line_ref(&next) else { panic!("{next:?}") };
    }

    #[test]
    fn rejecting_every_proposal_with_more_to_send_proposes_the_next_batch() {
        let all = entries(6);
        let session = AwaitingSid::new_outgoing(&partner(), entries(6));
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        let (_, next) = step_line(expect_line(next), "FS +++++");
        let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BIDX 4 0");
        let (_, next) = step_line(expect_line(next), "F>");

        let (actions, next) = expect_decide(next).decide(vec![Disposition::Reject]);

        assert_eq!(actions, vec![FwdAction::Send(b"FS -\r".to_vec()), proposed(&all[5..])]);
        let LinePhase::AwaitingFs(_) = &expect_line_ref(&next) else { panic!("{next:?}") };
    }

    #[test]
    fn when_the_partner_quits_the_rest_waits_for_another_session() {
        let session = AwaitingSid::new_outgoing(&partner(), entries(6));
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        let (_, next) = step_line(expect_line(next), "FS +++++");

        let (actions, next) = step_line(expect_line(next), "FQ");

        assert_eq!(actions, marked(1..=5));
        expect_done(next, End::Disconnect);
    }

    #[test]
    fn the_transfer_title_is_the_subject() {
        let mut entry = make_tx_entry(message::Id(5), "VK2DOT", "5_N7LEM", b"body");
        entry.subject = "Fifth try".into();
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

        let (actions, _) = step_line(expect_line(next), "FS +");

        let FwdAction::Send(frame) = &actions[0] else {
            panic!("expected Send, got {:?}", actions[0]);
        };
        let (transfer::Body { title, body, .. }, _) = transfer::decode(frame).unwrap();
        assert_eq!(title, "Fifth try");
        assert_eq!(lzhuf::decompress(&body, lzhuf::Framing::B0, 64).unwrap(), b"body");
    }

    #[test]
    fn a_long_subject_is_cut_to_the_title_limit_on_a_character_boundary() {
        let mut entry = make_tx_entry(message::Id(5), "VK2DOT", "5_N7LEM", b"body");
        entry.subject = "é".repeat(200);
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

        let (actions, _) = step_line(expect_line(next), "FS +");

        let FwdAction::Send(frame) = &actions[0] else {
            panic!("expected Send, got {:?}", actions[0]);
        };
        let (transfer::Body { title, .. }, _) = transfer::decode(frame).unwrap();
        assert_eq!(title, "é".repeat(123));
    }

    #[test]
    fn a_message_without_a_subject_is_titled_by_its_bid() {
        let entry = make_tx_entry(message::Id(5), "VK2DOT", "5_N7LEM", b"body");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

        let (actions, _) = step_line(expect_line(next), "FS +");

        let FwdAction::Send(frame) = &actions[0] else {
            panic!("expected Send, got {:?}", actions[0]);
        };
        let (transfer::Body { title, .. }, _) = transfer::decode(frame).unwrap();
        assert_eq!(title, "5_N7LEM");
    }

    #[test]
    fn b2_receive_bad_compression_returns_error() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
        let rx = expect_line(next);

        let (_, next) = step_line(rx, "FC EM BAD_BID 100 50 0");
        let rx = expect_line(next);
        let next = accept_all(step_line(rx, "F>").1);
        let binary_phase = match next {
            Transition::Binary(bp) => bp,
            _ => panic!("expected Binary phase"),
        };

        let bad_data = vec![0xFF, 0xFE, 0xFD, 0xFC, 0xFB];
        let framed = transfer::encode("BAD_BID", &bad_data, 0).unwrap();
        let (actions, _) = binary_phase.process_data(&mut framed.to_vec());

        assert_eq!(actions.len(), 1);
        assert!(
            matches!(&actions[0], FwdAction::Error(Error::Body(bodies::Error::Lzhuf(_)))),
            "{actions:?}"
        );
    }

    #[test]
    fn b2_mixed_session_flow() {
        let entry =
            make_tx_entry(message::Id(99), "VK2DOT", "MIX_BID", b"Mixed session test body data");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        assert_eq!(session.on_connected(), vec![our_sid()]);

        let (sid_actions, next) =
            step_line(LinePhase::AwaitingSid(session), "[RMS Express-1.5.43.0-B2FHIM$]");
        let af = awaiting_fs(next);
        assert_eq!(af.transfer, Transfer::Blocks(Bodies::B2));
        assert_eq!(sid_actions, vec![proposals_of(&af.batch)]);
        let body = transfer::encode(&af.batch[0].title, &af.batch[0].wire, 0).unwrap();

        let (fs_actions, next) = step_line(LinePhase::AwaitingFs(af), "FS +");
        assert_eq!(fs_actions, vec![FwdAction::Send(body)]);

        let (actions, next) = step_line(expect_line(next), "FF");
        assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(99) }, fq()]);
        expect_done(next, End::PartnerDisconnects);
    }

    #[test]
    fn b2_fallback_when_one_side_no_b2() {
        let entry = make_tx_entry(message::Id(1), "VK2DOT", "FB_BID", b"Fallback body");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        match next {
            Transition::Line(LinePhase::AwaitingFs(af)) => {
                assert_eq!(af.transfer, Transfer::Blocks(Bodies::B0));
                assert!(
                    matches!(
                        &af.batch[0].proposal,
                        Proposal::Message(Message { format: Kind::Binary, .. })
                    ),
                    "{:?}",
                    af.batch[0].proposal
                );
            }
            _ => panic!("expected AwaitingFs"),
        }
    }

    // --- DIDADIT ---

    const DIDADIT_SID: &str = "[noded-0.1.0-FHBD$]";

    fn collect_sends(actions: &[FwdAction]) -> Vec<u8> {
        let mut out = Vec::new();
        for a in actions {
            if let FwdAction::Send(data) = a {
                out.extend_from_slice(data);
            }
        }
        out
    }

    fn collect_sends_didadit(actions: &[DidaditAction]) -> Vec<u8> {
        let mut out = Vec::new();
        for a in actions {
            if let DidaditAction::Send(data) = a {
                out.extend_from_slice(data);
            }
        }
        out
    }

    // -- Negotiation --

    #[test]
    fn didadit_negotiation_both_support() {
        let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
        match next {
            Transition::Line(LinePhase::AwaitingFs(ref af)) => {
                assert_eq!(af.transfer, Transfer::Didadit);
            }
            _ => panic!("expected AwaitingFs"),
        }
    }

    #[test]
    fn a_partner_accepting_fewer_than_we_proposed_takes_its_turn_without_a_panic() {
        // FS --+ for a two-message batch passed the accepted check on
        // three dispositions and then expected one among two.
        let e1 = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"msg1");
        let e2 = make_tx_entry(message::Id(2), "W1AW", "BID2", b"msg2");
        let session = AwaitingSid::new_outgoing(&partner(), vec![e1, e2]);
        session.on_connected();
        let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
        let (actions, next) = step_line(expect_line(next), "FS --+");
        assert_eq!(actions, vec![]);
        assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))), "{next:?}");
    }

    #[test]
    fn didadit_negotiation_remote_no_didadit() {
        let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
        match next {
            Transition::Line(LinePhase::AwaitingFs(ref af)) => {
                assert_eq!(af.transfer, Transfer::Blocks(Bodies::B0));
            }
            _ => panic!("expected AwaitingFs"),
        }
    }

    #[test]
    fn didadit_overrides_b2() {
        let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), "[TestBBS-1.0-FHB2D$]");
        match next {
            Transition::Line(LinePhase::AwaitingFs(ref af)) => {
                assert_eq!(af.transfer, Transfer::Didadit);
            }
            _ => panic!("expected AwaitingFs"),
        }
    }

    // -- DIDADIT send --

    #[test]
    fn didadit_fs_accept_starts_sender() {
        let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID1", b"Hello DIDADIT");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
        let af = expect_line(next);

        let (actions, next) = step_line(af, "FS +");
        assert!(matches!(next, Transition::Binary(BinaryPhase::SendingDidadit(_))));

        let bytes = collect_sends(&actions);
        assert!(bytes.windows(9).any(|w| w == b"#DIDADIT#"), "handshake should contain #DIDADIT#",);
    }

    #[test]
    fn didadit_send_small_message() {
        let body = b"Hello DIDADIT world!";
        let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID_D1", body);
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
        let af = expect_line(next);

        let (fs_actions, next) = step_line(af, "FS +");
        let binary_phase = match next {
            Transition::Binary(bp) => bp,
            _ => panic!("expected Binary phase"),
        };

        // Create a receiver-side DidaditSession to drive the protocol.
        let mut receiver = DidaditSession::new_receiver();
        let sender_bytes = collect_sends(&fs_actions);
        receiver.receive_bytes(&sender_bytes);

        let mut marked_ids = Vec::new();
        let mut phase_slot = Some(binary_phase);
        let mut ended = None;
        let mut last_send = Vec::new();

        for _ in 0..20 {
            let rx_actions = receiver.drain_actions();
            let rx_bytes = collect_sends_didadit(&rx_actions);

            if !rx_bytes.is_empty() {
                let bp = phase_slot.take().expect("phase consumed");
                let (fwd_actions, outcome) = bp.process_data(&mut rx_bytes.to_vec());
                marked_ids.extend(fwd_actions.iter().filter_map(|a| match a {
                    FwdAction::MarkForwarded { msg_id } => Some(*msg_id),
                    _ => None,
                }));

                let tx_bytes = collect_sends(&fwd_actions);
                if !tx_bytes.is_empty() {
                    receiver.receive_bytes(&tx_bytes);
                }
                if let Some(FwdAction::Send(bytes)) = fwd_actions.last() {
                    last_send = bytes.clone();
                }

                match outcome {
                    Transition::Binary(bp) => phase_slot = Some(bp),
                    Transition::Line(_) | Transition::Decide(_) => {
                        panic!("a DIDADIT sender says FQ itself")
                    }
                    Transition::Done(end) => {
                        ended = Some(end);
                        break;
                    }
                }
            }
        }

        assert_eq!(marked_ids, vec![message::Id(42)]);
        assert_eq!(last_send, b"FQ\r");
        assert_eq!(ended, Some(End::PartnerDisconnects));
    }

    #[test]
    fn didadit_send_reject_skip() {
        let e1 = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"msg1");
        let e2 = make_tx_entry(message::Id(2), "W1AW", "BID2", b"msg2");
        let session = AwaitingSid::new_outgoing(&partner(), vec![e1, e2]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
        let af = expect_line(next);

        let (actions, next) = step_line(af, "FS -+");
        assert!(matches!(next, Transition::Binary(BinaryPhase::SendingDidadit(_))));

        let bytes = collect_sends(&actions);
        assert!(!bytes.is_empty(), "should emit handshake/data for second message");
    }

    #[test]
    fn a_didadit_partner_that_rejects_everything_gets_the_turn() {
        let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"msg");
        let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);

        let (actions, next) = step_line(expect_line(next), "FS -");
        assert_eq!(actions, vec![]);
        assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
    }

    // -- DIDADIT receive --

    #[test]
    fn didadit_receive_starts_receiver() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
        let rx = expect_line(next);

        let (_, next) = step_line(rx, "FB P VK2DOT N7LEM NOAM BID456 100 0");
        let rx = expect_line(next);

        let next = accept_all(step_line(rx, "F>").1);
        assert!(matches!(next, Transition::Binary(BinaryPhase::ReceivingDidadit(_))));
    }

    #[test]
    fn didadit_receive_small_message() {
        let body = b"Received via DIDADIT";
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
        let rx = expect_line(next);

        let (_, next) = step_line(rx, "FB P VK2DOT N7LEM NOAM DBID1 100 0");
        let rx = expect_line(next);

        let next = accept_all(step_line(rx, "F>").1);
        let binary_phase = match next {
            Transition::Binary(bp) => bp,
            _ => panic!("expected Binary phase"),
        };

        // Build the DIDADIT sender-side data.
        let md5_hex = format!("{:x}", <md5::Md5 as md5::Digest>::digest(body));
        let info = InfoFields {
            filename: "DBID1".into(),
            file_size: body.len() as u64,
            file_md5: md5_hex,
            file_date: None,
            protocol_version: 1,
        };
        let mut sender = DidaditSession::new_sender(info);
        sender.on_connected();

        let mut stored: Vec<(String, Vec<u8>)> = Vec::new();
        let mut phase_slot = Some(binary_phase);
        let mut done = false;

        for _ in 0..30 {
            if done {
                break;
            }

            let actions = sender.drain_actions();
            if actions.is_empty() {
                if phase_slot.is_some() {
                    continue;
                }
                break;
            }

            for a in actions {
                match a {
                    DidaditAction::Send(d) => {
                        let bp = phase_slot.take().expect("phase consumed twice");
                        let (fwd, outcome) = bp.process_data(&mut d.to_vec());
                        for fa in &fwd {
                            if let FwdAction::StoreMessage(delivery) = fa {
                                stored.push((delivery.bid.clone(), delivery.body.to_vec()));
                            }
                        }
                        let reply = collect_sends(&fwd);
                        if !reply.is_empty() {
                            sender.receive_bytes(&reply);
                        }
                        match outcome {
                            Transition::Binary(bp) => phase_slot = Some(bp),
                            Transition::Done(_) | Transition::Line(_) | Transition::Decide(_) => {
                                done = true;
                                break;
                            }
                        }
                    }
                    DidaditAction::NeedData { offset, length } => {
                        let start = offset as usize;
                        let end = (start + length as usize).min(body.len());
                        sender.provide_data(offset, &body[start..end]);
                        let file_size = sender.info().map(|i| i.file_size).unwrap_or(0);
                        if (offset + (end - start) as u64) >= file_size {
                            sender.finish_sending();
                        }
                    }
                    _ => {}
                }
            }
        }

        assert_eq!(stored, vec![("DBID1".to_owned(), body.to_vec())]);
    }

    #[test]
    fn didadit_receive_error() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
        let rx = expect_line(next);

        let (_, next) = step_line(rx, "FB P VK2DOT N7LEM NOAM EBID 100 0");
        let rx = expect_line(next);

        let next = accept_all(step_line(rx, "F>").1);
        let binary_phase = match next {
            Transition::Binary(bp) => bp,
            _ => panic!("expected Binary phase"),
        };

        // Send the DIDADIT handshake, then an ERR block.
        let mut sender = DidaditSession::new_sender(InfoFields {
            filename: "EBID".into(),
            file_size: 10,
            file_md5: "d".repeat(32),
            file_date: None,
            protocol_version: 1,
        });
        sender.on_connected();

        let tx = sender.drain_actions();
        let handshake_bytes = collect_sends_didadit(&tx);
        let (fwd, outcome) = binary_phase.process_data(&mut handshake_bytes.to_vec());
        let binary_phase = match outcome {
            Transition::Binary(bp) => bp,
            Transition::Done(_) | Transition::Line(_) | Transition::Decide(_) => {
                panic!("should continue")
            }
        };
        let rx_bytes = collect_sends(&fwd);
        sender.receive_bytes(&rx_bytes);
        sender.drain_actions(); // Consume INFO send.

        // Inject an ABORT block directly.
        let abort = crate::protocol::didadit::block::encode_abort();
        let wire = abort.encode();
        let framed = crate::protocol::didadit::framing::encode(&wire);
        let (fwd, _outcome) = binary_phase.process_data(&mut framed.to_vec());
        assert!(
            fwd.iter().any(|a| matches!(a, FwdAction::Error(_))),
            "should produce an error on abort",
        );
    }

    // -- Integration --

    #[test]
    fn didadit_end_to_end_send_receive() {
        let body = b"End to end DIDADIT test message";

        // Sender side: ForwardSession with one message to send.
        let entry = make_tx_entry(message::Id(99), "VK2DOT", "E2E_BID", body);
        let tx_session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
        tx_session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(tx_session), DIDADIT_SID);
        let af = expect_line(next);
        let (fs_actions, next) = step_line(af, "FS +");
        let tx_binary = match next {
            Transition::Binary(bp) => bp,
            _ => panic!("expected Binary phase"),
        };

        // Receiver side: ForwardSession receiving one proposal.
        let rx_session = AwaitingSid::new_outgoing(&partner(), vec![]);
        rx_session.on_connected();

        let (_, next) = step_line(LinePhase::AwaitingSid(rx_session), DIDADIT_SID);
        let rx = expect_line(next);
        let (_, next) = step_line(rx, "FB P N7LEM VK2DOT NOAM E2E_BID 100 0");
        let rx = expect_line(next);
        let next = accept_all(step_line(rx, "F>").1);
        let rx_binary = match next {
            Transition::Binary(bp) => bp,
            _ => panic!("expected Binary phase"),
        };

        let mut stored: Vec<(String, Vec<u8>)> = Vec::new();
        let mut marked: Vec<message::Id> = Vec::new();

        let mut pending_for_rx = collect_sends(&fs_actions);
        let mut rx_slot = Some(rx_binary);
        let mut tx_slot = Some(tx_binary);

        for _ in 0..30 {
            if pending_for_rx.is_empty() {
                break;
            }

            let rx_bp = match rx_slot.take() {
                Some(bp) => bp,
                None => break,
            };
            let (fwd, outcome) = rx_bp.process_data(&mut pending_for_rx.to_vec());
            pending_for_rx.clear();
            for a in &fwd {
                if let FwdAction::StoreMessage(delivery) = a {
                    stored.push((delivery.bid.clone(), delivery.body.to_vec()));
                }
            }
            let reply_bytes = collect_sends(&fwd);
            match outcome {
                Transition::Binary(bp) => rx_slot = Some(bp),
                Transition::Done(_) | Transition::Line(_) | Transition::Decide(_) => {}
            }

            if !reply_bytes.is_empty() {
                let tx_bp = match tx_slot.take() {
                    Some(bp) => bp,
                    None => break,
                };
                let (fwd2, outcome2) = tx_bp.process_data(&mut reply_bytes.to_vec());
                for a in &fwd2 {
                    if let FwdAction::MarkForwarded { msg_id } = a {
                        marked.push(*msg_id);
                    }
                }
                pending_for_rx = collect_sends(&fwd2);
                match outcome2 {
                    Transition::Binary(bp) => tx_slot = Some(bp),
                    Transition::Done(_) | Transition::Line(_) | Transition::Decide(_) => {}
                }
            }
        }

        assert!(marked.contains(&message::Id(99)), "sender should mark message forwarded");
        assert!(!stored.is_empty(), "receiver should store the message");
        assert_eq!(stored[0].0, "E2E_BID");
        assert_eq!(stored[0].1, body);
    }

    #[test]
    fn didadit_fallback_no_flag() {
        let entry = make_tx_entry(message::Id(1), "VK2DOT", "STD_BID", b"Standard body");
        let (actions, next) = after_fs(vec![entry], "FS +");
        let body = transfer::encode(
            "STD_BID",
            &lzhuf::compress(b"Standard body", lzhuf::Framing::B0).unwrap(),
            0,
        )
        .unwrap();
        assert_eq!(actions, vec![FwdAction::Send(body)]);

        let (actions, next) = step_line(expect_line(next), "FF");
        assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(1) }, fq()]);
        expect_done(next, End::PartnerDisconnects);
    }

    #[test]
    fn didadit_sid_advertises_d_flag() {
        let session = AwaitingSid::new_outgoing(&partner(), vec![]);
        let actions = session.on_connected();
        match &actions[0] {
            FwdAction::Send(data) => {
                let s = String::from_utf8_lossy(data);
                assert!(s.contains('D'), "SID should contain 'D' flag: {}", s);
            }
            _ => panic!("expected Send"),
        }
    }

    fn mbl_partner(ctrl_z: bool) -> ForwardRemoteConfig {
        ForwardRemoteConfig {
            forwarding: crate::types::config::Forwarding::Mbl { ctrl_z },
            ..ForwardRemoteConfig::new(crate::types::station::Id::parse("W1AW").unwrap())
        }
    }

    fn said(actions: &[FwdAction]) -> String {
        actions
            .iter()
            .filter_map(|a| match a {
                FwdAction::Send(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_partner_that_offers_no_blocks_is_sent_plain_text_at_its_prompt() {
        let queue = vec![
            make_tx_entry(message::Id(1), "K1ABC", "1_N7LEM", b"first\r"),
            make_tx_entry(message::Id(2), "VK2DOT", "2_N7LEM", b"second\r"),
        ];
        let phase = AwaitingSid::new_outgoing(&mbl_partner(false), queue);
        assert_eq!(
            said(&phase.on_connected()),
            "[noded-0.1.0-H$]\r".replace("0.1.0", env!("CARGO_PKG_VERSION")),
            "our SID offers neither F nor B"
        );

        let (actions, next) = step_line(LinePhase::AwaitingSid(phase), "[MBL-2.0-H$]");
        assert_eq!(said(&actions), "", "nothing goes until the prompt comes");

        let (actions, next) = step_line(expect_line(next), "W1AW >");
        assert_eq!(said(&actions), "SP K1ABC @ NOAM\rfirst\r/EX\r");

        let (actions, next) = step_line(expect_line(next), "W1AW >");
        assert_eq!(said(&actions), "SP VK2DOT @ NOAM\rsecond\r/EX\r");

        let (actions, done) = step_line(expect_line(next), "W1AW >");
        assert_eq!(said(&actions), "B\r");
        assert!(matches!(done, Transition::Done(_)));
    }

    #[test]
    fn a_partner_that_asks_for_it_ends_a_body_with_ctrl_z() {
        let queue = vec![make_tx_entry(message::Id(1), "K1ABC", "1_N7LEM", b"only\r")];
        let phase = AwaitingSid::new_outgoing(&mbl_partner(true), queue);
        let (_, next) = step_line(LinePhase::AwaitingSid(phase), "[MBL-2.0-H$]");
        let (actions, _) = step_line(expect_line(next), "W1AW >");
        assert_eq!(said(&actions), "SP K1ABC @ NOAM\ronly\r\u{1a}");
    }
}
