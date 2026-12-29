// SPDX-License-Identifier: ISC

use std::ops::ControlFlow;

use bytes::Bytes;
use tokio::time::{Duration, Instant};

use crate::forward::Gone;
use crate::forward::Handle as ForwardHandle;
use crate::forward::Rejection;
use crate::fwd_history::Outcome;
use urf::circuit::Circuit;
use urf::circuit::IdleLimit;
use urf::circuit::Received;
use urf::packetd::{NotConnected, ProtocolError};
use urf::station;
use urf_config::ForwardRemoteConfig;
use urf_forward::fbb::HANGUP_WAIT;
use urf_forward::fbb::proposal::Disposition;
use urf_forward::fbb::sid::{Offer, SidFlags};
use urf_forward::fbb::take_line;
use urf_forward::session::AwaitingSid;
use urf_forward::session::BinaryPhase;
use urf_forward::session::End;
use urf_forward::session::FwdAction;
use urf_forward::session::LinePhase;
use urf_forward::session::Transition;
use urf_forward::session::TxEntry;
use urf_forward::session::failed;
use urf_mail::Caller;
use urf_mail::message;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Forward(#[from] crate::Error),
    #[error(transparent)]
    Refused(#[from] Rejection),
    #[error("protocol error: {0}")]
    Session(#[from] urf_forward::session::Error),
    #[error(transparent)]
    Gone(#[from] Gone),
}

pub trait Failure {
    fn is_ours(&self) -> bool;
}

impl Failure for Error {
    fn is_ours(&self) -> bool {
        match self {
            Self::Forward(_) | Self::Refused(_) => true,
            Self::Session(_) => false,
            Self::Gone(gone) => gone.is_ours(),
        }
    }
}

impl Failure for Gone {
    fn is_ours(&self) -> bool {
        matches!(self, Self::Packetd(_))
    }
}

impl Failure for ProtocolError {
    fn is_ours(&self) -> bool {
        match self {
            Self::NotConfigured
            | Self::Failed(_)
            | Self::NotConnected(NotConnected::Packetd(_)) => true,
            Self::NotConnected(_) => false,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Untold {
    #[error("{0} message(s) are not confirmed")]
    Receipts(usize),
    #[error(transparent)]
    Outcome(#[from] crate::Error),
}

#[derive(Clone, Copy)]
enum Ended {
    Completed,
    Failed,
}

pub struct Ledger {
    started: tokio::time::Instant,
    sizes: std::collections::HashMap<message::Id, u64>,
    answered: std::collections::HashSet<message::Id>,
    delivered: u64,
    unconfirmed: Vec<message::Id>,
    ended: Option<Ended>,
}

impl Ledger {
    pub fn open(tx_queue: &[TxEntry]) -> Self {
        Self {
            started: tokio::time::Instant::now(),
            sizes: tx_queue
                .iter()
                .map(|entry| (entry.msg_id, entry.proposal.size as u64))
                .collect(),
            answered: std::collections::HashSet::new(),
            delivered: 0,
            unconfirmed: Vec::new(),
            ended: None,
        }
    }

    pub fn answered(&mut self, msg_id: message::Id) {
        self.answered.insert(msg_id);
    }

    pub fn taken(&mut self, msg_id: message::Id) {
        self.answered(msg_id);
        self.delivered += self.sizes.get(&msg_id).copied().unwrap_or(0);
        self.unconfirmed.push(msg_id);
    }

    fn refused(&mut self, msg_id: message::Id) {
        self.answered(msg_id);
        self.unconfirmed.push(msg_id);
    }

    fn left_queued(&mut self, msg_id: message::Id) {
        self.sizes.remove(&msg_id);
    }

    pub fn completed(&mut self) {
        self.ended = Some(Ended::Completed);
    }

    pub fn failed(&mut self, why: &impl Failure) {
        if !why.is_ours() {
            self.ended = Some(Ended::Failed);
        }
    }

    pub async fn confirm(&mut self, fwd: &ForwardHandle, remote: &station::Id) {
        for msg_id in self.unconfirmed.clone() {
            match fwd.confirm_sent(msg_id, *remote).await {
                Ok(()) => self.unconfirmed.retain(|&unconfirmed| unconfirmed != msg_id),
                Err(e) => {
                    log::warn!("Forward[{remote}]: confirming that #{msg_id} was sent: {e}");
                }
            }
        }
    }

    pub async fn close(mut self, fwd: &ForwardHandle, remote: &station::Id) -> Result<(), Untold> {
        let rtt = self.started.elapsed();
        self.confirm(fwd, remote).await;
        let reported: Option<(Vec<message::Id>, Outcome)> = self.ended.map(|ended| match ended {
            Ended::Completed => {
                let delivered = Outcome::Delivered { rtt, bytes: self.delivered };
                (self.answered.into_iter().collect(), delivered)
            }
            Ended::Failed => (self.sizes.into_keys().collect(), Outcome::Failed { rtt }),
        });
        if let Some((messages, outcome)) = reported
            && !messages.is_empty()
        {
            fwd.session_ended(remote, messages, outcome).await?;
        }
        match self.unconfirmed.len() {
            0 => Ok(()),
            missing => Err(Untold::Receipts(missing)),
        }
    }
}

pub trait Link: Send {
    fn recv(&mut self) -> impl std::future::Future<Output = Result<Received, Gone>> + Send;
    fn send(&mut self, data: Bytes) -> impl std::future::Future<Output = Result<(), Gone>> + Send;
    fn close(&mut self) -> impl std::future::Future<Output = ()> + Send;
}

pub struct CircuitLink {
    circuit: Circuit,
    idle: IdleLimit,
    last_activity: Instant,
}

impl CircuitLink {
    pub fn new(circuit: Circuit, idle: Duration) -> Self {
        Self { circuit, idle: IdleLimit::After(idle), last_activity: Instant::now() }
    }

    pub fn circuit(&mut self) -> &mut Circuit {
        &mut self.circuit
    }

    pub fn restart_idle(&mut self, idle: Duration) {
        self.idle = IdleLimit::After(idle);
        self.last_activity = Instant::now();
    }

    pub async fn hang_up(self) {
        if let Err(idle) = self.circuit.hang_up(self.last_activity, self.idle).await {
            log::info!("hung up on a partner that had not taken all we sent: {idle}");
        }
    }
}

pub async fn send_on(circuit: &mut Circuit, data: Bytes) -> Result<(), Gone> {
    if circuit.send(data).await.is_ok() {
        return Ok(());
    }
    loop {
        if let Received::Closed(close) = circuit.recv().await {
            return Err(Gone::closed(close));
        }
    }
}

impl Link for CircuitLink {
    async fn recv(&mut self) -> Result<Received, Gone> {
        let output = self.circuit.output();
        let heard = self.circuit.recv();
        let received = output.unless_idle(&mut self.last_activity, self.idle, heard).await?;
        self.last_activity = Instant::now();
        Ok(received)
    }

    async fn send(&mut self, data: Bytes) -> Result<(), Gone> {
        let output = self.circuit.output();
        let sent = send_on(&mut self.circuit, data);
        output.unless_idle(&mut self.last_activity, self.idle, sent).await?
    }

    async fn close(&mut self) {
        self.circuit.disconnect();
    }
}

pub async fn answer<L: Link>(
    fwd: &ForwardHandle,
    remote: &station::Id,
    caller: Caller,
    l4: &mut L,
    offer: Option<Offer>,
    theirs: &SidFlags,
) -> Result<End, Error> {
    let tx_queue = match offer {
        Some(_) => fwd.tx_queue(remote).await?,
        None => Vec::new(),
    };
    let ours = offer.unwrap_or_else(|| Offer::to(None));
    let mut ledger = Ledger::open(&tx_queue);
    let first = LinePhase::answering(ours, *theirs, tx_queue);
    let outcome = run_phases(fwd, first, remote, caller, l4, &mut ledger, Vec::new()).await;
    let outcome = finish(l4, &mut ledger, outcome).await;
    if let Err(e) = ledger.close(fwd, remote).await {
        log::warn!("Forward[{remote}]: telling messagesd how the session ended: {e}");
    }
    outcome
}

pub async fn call<L: Link>(
    fwd: &ForwardHandle,
    l4: &mut L,
    partner: &ForwardRemoteConfig,
    tx_queue: Vec<TxEntry>,
    ledger: &mut Ledger,
    heard: Vec<u8>,
) -> Result<End, Error> {
    // Create and start the forward session state machine.
    let phase = LinePhase::AwaitingSid(AwaitingSid::new_outgoing(partner, tx_queue));
    let first = (Vec::new(), Transition::Line(phase));
    run_phases(fwd, first, &partner.id, Caller::OverTheAir, l4, ledger, heard).await
}

pub async fn finish<L: Link, E: Failure>(
    l4: &mut L,
    ledger: &mut Ledger,
    outcome: Result<End, E>,
) -> Result<End, E> {
    let end = match &outcome {
        Ok(end) => {
            ledger.completed();
            *end
        }
        Err(why) => {
            ledger.failed(why);
            End::Disconnect
        }
    };
    hang_up(l4, end).await;
    outcome
}

pub async fn hang_up<L: Link>(l4: &mut L, end: End) {
    if end == End::PartnerDisconnects {
        let gone = async { while let Ok(Received::Data(_)) = l4.recv().await {} };
        let _ = tokio::time::timeout(HANGUP_WAIT, gone).await;
    }
    l4.close().await;
}

enum Phase {
    Line(LinePhase),
    Binary(BinaryPhase),
}

async fn run_phases<L: Link>(
    fwd: &ForwardHandle,
    first: (Vec<FwdAction>, Transition),
    remote: &station::Id,
    caller: Caller,
    l4: &mut L,
    ledger: &mut Ledger,
    mut buf: Vec<u8>,
) -> Result<End, Error> {
    let mut phase = match carry_out(fwd, first, remote, caller, l4, ledger).await? {
        ControlFlow::Continue(phase) => phase,
        ControlFlow::Break(end) => return Ok(end),
    };

    loop {
        loop {
            let binary = matches!(phase, Phase::Binary(_));
            let step = match phase {
                Phase::Line(lp) => match take_line(&mut buf) {
                    Ok(Some(line)) => lp.process_line(&line),
                    Ok(None) => {
                        phase = Phase::Line(lp);
                        break;
                    }
                    Err(too_long) => failed(Vec::new(), too_long.into()),
                },
                Phase::Binary(bp) => {
                    if buf.is_empty() {
                        phase = Phase::Binary(bp);
                        break;
                    }
                    bp.process_data(&mut buf)
                }
            };
            phase = match carry_out(fwd, step, remote, caller, l4, ledger).await? {
                ControlFlow::Continue(phase) => phase,
                ControlFlow::Break(end) => return Ok(end),
            };
            if binary && matches!(phase, Phase::Binary(_)) {
                break;
            }
        }

        buf.extend_from_slice(&next_data(l4).await?);
    }
}

async fn carry_out<L: Link>(
    fwd: &ForwardHandle,
    (mut actions, mut next): (Vec<FwdAction>, Transition),
    remote: &station::Id,
    caller: Caller,
    l4: &mut L,
    ledger: &mut Ledger,
) -> Result<ControlFlow<End, Phase>, Error> {
    loop {
        dispatch_fwd_actions(fwd, actions, remote, caller, l4, ledger).await?;
        match next {
            Transition::Line(lp) => return Ok(ControlFlow::Continue(Phase::Line(lp))),
            Transition::Binary(bp) => return Ok(ControlFlow::Continue(Phase::Binary(bp))),
            Transition::Decide(deciding) => {
                let proposals = deciding.proposals().cloned().collect();
                let decisions = fwd.decide(caller, proposals).await?;
                let dispositions = decisions.into_iter().map(Disposition::from).collect();
                (actions, next) = deciding.decide(dispositions);
            }
            Transition::Done(end) => return Ok(ControlFlow::Break(end)),
        }
    }
}

async fn next_data<L: Link>(l4: &mut L) -> Result<Bytes, Gone> {
    loop {
        if let Some(data) = Gone::heard(l4.recv().await?)? {
            return Ok(data);
        }
    }
}

async fn dispatch_fwd_actions<L: Link>(
    fwd: &ForwardHandle,
    actions: Vec<FwdAction>,
    remote: &station::Id,
    caller: Caller,
    l4: &mut L,
    ledger: &mut Ledger,
) -> Result<(), Error> {
    let mut receipts = false;
    for action in &actions {
        match action {
            FwdAction::MarkForwarded { msg_id } => {
                ledger.taken(*msg_id);
                receipts = true;
            }
            FwdAction::MarkRefused { msg_id } => {
                ledger.refused(*msg_id);
                receipts = true;
            }
            FwdAction::Deferred { msg_id } => ledger.answered(*msg_id),
            FwdAction::LeaveQueued { msg_id } => ledger.left_queued(*msg_id),
            FwdAction::Send(_) | FwdAction::StoreMessage(_) | FwdAction::Error(_) => {}
        }
    }
    if receipts {
        ledger.confirm(fwd, remote).await;
    }
    for action in actions {
        match action {
            FwdAction::Send(data) => {
                l4.send(Bytes::from(data)).await?;
            }
            FwdAction::StoreMessage(delivery) => fwd.store(caller, delivery, remote).await?,
            FwdAction::MarkForwarded { .. }
            | FwdAction::MarkRefused { .. }
            | FwdAction::Deferred { .. } => {}
            FwdAction::LeaveQueued { msg_id } => {
                log::warn!(
                    "Forward[{remote}]: message #{msg_id} stays queued: \
                     its files cannot go in this session"
                );
            }
            FwdAction::Error(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;
    use tokio::time::sleep;

    use crate::Client;
    use crate::fwd_history::{DestinationHistory, PartnerStats};
    use crate::test_util::{Served, served, served_in};
    use messagesd::store::Stores;
    use messagesd::test_util::fail_to_confirm;
    use urf::circuit::pair;
    use urf::circuit::{Close, Reason};
    use urf::telemetry::testing::{keep_warnings, warnings_about};
    use urf_forward::fbb::BBS_IDLE_TIME;
    use urf_forward::fbb::lzhuf;
    use urf_forward::fbb::sid;
    use urf_forward::fbb::transfer;
    use urf_mail::Attachment;
    use urf_mail::message;
    use urf_mail::message::testing::{NOW, new_message};

    fn linked(capacity: usize) -> (CircuitLink, Circuit) {
        let (near, far) = pair(capacity);
        (CircuitLink::new(near, BBS_IDLE_TIME), far)
    }

    fn stored_bids(messagesd: &Served) -> Vec<String> {
        let stored = messagesd.stores.messages.all_headers().unwrap();
        stored.iter().map(|header| header.bid.to_string()).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn an_answering_session_says_fq_to_a_partner_with_nothing_and_waits_for_it_to_hang_up() {
        let (mut ours, mut partner) = linked(4);
        let fwd = served().client.forward();
        let remote = "VK2DOT".parse::<station::Id>().unwrap();
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        partner.send(Bytes::from_static(b"FF\r")).await.unwrap();
        let session = tokio::spawn(async move {
            answer(&fwd, &remote, Caller::OverTheAir, &mut ours, Some(Offer::to(None)), &theirs)
                .await
        });

        assert_eq!(partner.recv().await, Received::Data(Bytes::from_static(b"FQ\r")));
        partner.disconnect();
        assert_eq!(session.await.unwrap().unwrap(), End::PartnerDisconnects);
    }

    /// Everything the partner reads until the session is closed.
    async fn read_to_close(partner: &mut Circuit) -> Vec<u8> {
        let mut got = Vec::new();
        loop {
            match partner.recv().await {
                Received::Data(d) => got.extend_from_slice(&d),
                Received::Closed(_) => return got,
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    async fn read_until(partner: &mut Circuit, end: &[u8]) -> Vec<u8> {
        let mut got = Vec::new();
        while !got.ends_with(end) {
            match partner.recv().await {
                Received::Data(d) => got.extend_from_slice(&d),
                other => panic!("unexpected {other:?}"),
            }
        }
        got
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_goes_to_the_next_partner_octet_for_octet_as_it_came_from_the_last() {
        let messagesd = served();
        let messages = messagesd.stores.messages.clone();
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        let title = b"\x01\x11Tr\xE8s bien\x00";

        let (mut ours, mut partner) = linked(8);
        let fwd = messagesd.client.forward();
        let from = "VK2DOT".parse::<station::Id>().unwrap();
        let receiving = tokio::spawn(async move {
            answer(&fwd, &from, Caller::OverTheAir, &mut ours, Some(Offer::to(None)), &theirs).await
        });
        let proposed = b"FB P DL1ABC M\xDCNCHEN J\xD6RG 1_M\xDCLLER 4\rF> 6A\r";
        partner.send(Bytes::from_static(proposed)).await.unwrap();
        assert_eq!(read_until(&mut partner, b"\r").await, b"FS +\r");
        let body = lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap();
        let sum = body.iter().fold(0u8, |sum, octet| sum.wrapping_add(*octet));
        let length = u8::try_from(body.len()).unwrap();
        let sent = [
            &title[..],
            b"000000\x00",
            &[0x02, length],
            &body,
            &[0x04, sum.wrapping_neg()],
            b"FQ\r",
        ];
        partner.send(Bytes::from(sent.concat())).await.unwrap();
        receiving.await.unwrap().unwrap();

        let headers = messages.all_headers().unwrap();
        let [header] = &headers[..] else { panic!("{headers:?}") };
        assert_eq!(header.from.to_bstring(), "DL1ABC");
        let message::Columns { to, at } = header.dst.columns();
        assert_eq!((to, at), (b"J\xD6RG".into(), b"M\xDCNCHEN".into()));
        assert_eq!(header.bid.as_bstr(), b"1_M\xDCLLER");
        assert_eq!(header.subject.as_bstr(), b"Tr\xE8s bien");

        let next = "K1ABC".parse::<station::Id>().unwrap();
        messages.enqueue_for_remotes(header.id, vec![next], NOW).unwrap();
        let (mut ours, mut partner) = linked(8);
        let fwd = messagesd.client.forward();
        let sending = tokio::spawn(async move {
            answer(&fwd, &next, Caller::OverTheAir, &mut ours, Some(Offer::to(None)), &theirs).await
        });
        partner.send(Bytes::from_static(b"FF\r")).await.unwrap();
        let proposal = read_until(&mut partner, b"\r").await;
        assert!(
            proposal.starts_with(b"FB P DL1ABC M\xDCNCHEN J\xD6RG 1_M\xDCLLER "),
            "{}",
            proposal.escape_ascii()
        );
        partner.send(Bytes::from_static(b"FS +\rFQ\r")).await.unwrap();
        let transfer = read_to_close(&mut partner).await;
        assert!(transfer.starts_with(title), "{}", transfer.escape_ascii());
        sending.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn the_partners_ff_in_the_same_chunk_as_the_last_body_is_heard() {
        let (mut ours, mut partner) = linked(8);
        let messagesd = served();
        let fwd = messagesd.client.forward();
        let remote = "VK2DOT".parse::<station::Id>().unwrap();
        let partner = tokio::spawn(async move {
            partner
                .send(Bytes::from_static(
                    b"[FBB-7.0.10-FHB$]\rVK2DOT BBS>\rFB P VK2DOT NOAM N7LEM BID456 4 0\rF> 21\r",
                ))
                .await
                .unwrap();
            let mut got = Vec::new();
            while !got.ends_with(b"FS +\r") {
                match partner.recv().await {
                    Received::Data(d) => got.extend_from_slice(&d),
                    other => panic!("unexpected {other:?}"),
                }
            }
            let mut chunk = transfer::encode(
                &"Fifth try".into(),
                &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(),
                0,
            )
            .unwrap();
            chunk.extend_from_slice(b"FF\r");
            partner.send(Bytes::from(chunk)).await.unwrap();
            read_to_close(&mut partner).await
        });
        let phase = LinePhase::AwaitingSid(AwaitingSid::new_outgoing(
            &ForwardRemoteConfig::new("VK2DOT".parse::<station::Id>().unwrap()),
            vec![],
        ));

        let end = tokio::time::timeout(
            Duration::from_secs(60),
            run_phases(
                &fwd,
                (Vec::new(), Transition::Line(phase)),
                &remote,
                Caller::OverTheAir,
                &mut ours,
                &mut Ledger::open(&[]),
                Vec::new(),
            ),
        )
        .await
        .expect("the session must not wait for a line it already has")
        .unwrap();
        hang_up(&mut ours, end).await;

        assert_eq!(end, End::PartnerDisconnects);
        assert_eq!(partner.await.unwrap(), b"FF\rFQ\r");
        assert_eq!(stored_bids(&messagesd), ["BID456"]);
    }
    async fn a_body_in_two_pieces() -> Vec<String> {
        let (mut ours, mut partner) = linked(8);
        let messagesd = served();
        let fwd = messagesd.client.forward();
        let remote = "VK2DOT".parse::<station::Id>().unwrap();
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        let session = tokio::spawn(async move {
            answer(&fwd, &remote, Caller::OverTheAir, &mut ours, Some(Offer::to(None)), &theirs)
                .await
        });
        partner
            .send(Bytes::from_static(b"FB P VK2DOT NOAM N7LEM BID456 4 0\rF> 21\r"))
            .await
            .unwrap();
        let mut got = Vec::new();
        while !got.ends_with(b"FS +\r") {
            match partner.recv().await {
                Received::Data(d) => got.extend_from_slice(&d),
                other => panic!("unexpected {other:?}"),
            }
        }
        let body = transfer::encode(
            &"Fifth try".into(),
            &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(),
            0,
        )
        .unwrap();
        let (first, rest) = body.split_at(body.len() / 2);
        partner.send(Bytes::copy_from_slice(first)).await.unwrap();
        tokio::task::yield_now().await;
        partner.send(Bytes::copy_from_slice(rest)).await.unwrap();
        partner.send(Bytes::from_static(b"FQ\r")).await.unwrap();
        session.await.unwrap().unwrap();
        stored_bids(&messagesd)
    }

    #[test]
    fn a_body_split_across_two_reads_is_stored_rather_than_spun_on() {
        let (done_tx, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime =
                tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let _ = done_tx.send(runtime.block_on(a_body_in_two_pieces()));
        });
        let stored = done.recv_timeout(std::time::Duration::from_secs(20));
        assert_eq!(stored, Ok(vec!["BID456".to_owned()]));
    }

    async fn after_one_body(
        once_accepted: impl AsyncFnOnce(&Served),
    ) -> (Vec<u8>, bool, Result<End, String>) {
        let (mut ours, mut partner) = linked(8);
        let messagesd = served();
        let fwd = messagesd.client.forward();
        let remote = "VK2DOT".parse::<station::Id>().unwrap();
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        let session = tokio::spawn(async move {
            answer(&fwd, &remote, Caller::OverTheAir, &mut ours, Some(Offer::to(None)), &theirs)
                .await
                .map_err(|e| e.to_string())
        });
        partner
            .send(Bytes::from_static(b"FB P VK2DOT NOAM N7LEM BID456 4 0\rF> 21\r"))
            .await
            .unwrap();
        let mut got = Vec::new();
        while !got.ends_with(b"FS +\r") {
            match partner.recv().await {
                Received::Data(d) => got.extend_from_slice(&d),
                other => panic!("unexpected {other:?}"),
            }
        }
        once_accepted(&messagesd).await;
        let body = transfer::encode(
            &"Fifth try".into(),
            &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(),
            0,
        )
        .unwrap();
        partner.send(Bytes::from(body)).await.unwrap();
        let closed = loop {
            match tokio::time::timeout(Duration::from_secs(60), partner.recv()).await {
                Ok(Received::Data(d)) => got.extend_from_slice(&d),
                Ok(Received::Closed(_)) => break true,
                Err(_) => break false,
                Ok(other) => panic!("unexpected {other:?}"),
            }
        };
        drop(partner);
        (got, closed, session.await.unwrap())
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_the_store_fails_to_keep_ends_the_session_without_a_receipt() {
        let (heard, closed, end) =
            after_one_body(async |messagesd| messagesd.client.quiesce().await.unwrap()).await;

        assert_eq!(heard, b"FS +\r");
        assert!(closed);
        assert_eq!(end, Err("messagesd: the station is shutting down".to_owned()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_the_store_already_holds_is_acknowledged_with_our_turn() {
        let (heard, closed, end) = after_one_body(async |messagesd| {
            let known = message::New {
                bid: message::Bid::new("BID456"),
                ..new_message(message::Type::Personal, "VK2DOT", "N7LEM", "Fifth try", NOW)
            };
            messagesd.stores.messages.create_message(known, "body").unwrap();
        })
        .await;

        assert_eq!(heard, b"FS +\rFF\r");
        assert!(!closed);
        assert_eq!(end, Err("the partner hung up".to_owned()));
    }

    #[tokio::test(start_paused = true)]
    async fn after_saying_fq_the_session_waits_for_the_partner_to_hang_up() {
        let (mut ours, partner) = linked(4);
        let t0 = tokio::time::Instant::now();
        let partner = tokio::spawn(async move {
            partner.send(bytes::Bytes::from_static(b"FQ\r")).await.unwrap();
            sleep(Duration::from_secs(3)).await;
            partner.disconnect();
        });

        hang_up(&mut ours, End::PartnerDisconnects).await;

        assert_eq!(t0.elapsed(), Duration::from_secs(3));
        partner.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_never_hangs_up_is_given_up_on_after_thirty_seconds() {
        let (mut ours, mut partner) = linked(4);
        let t0 = tokio::time::Instant::now();

        hang_up(&mut ours, End::PartnerDisconnects).await;

        assert_eq!(t0.elapsed(), Duration::from_secs(30));
        assert_eq!(partner.recv().await, Received::Closed(Close::normal()));
    }

    #[tokio::test(start_paused = true)]
    async fn on_the_partners_fq_the_session_hangs_up_at_once() {
        let (mut ours, mut partner) = linked(4);
        let t0 = tokio::time::Instant::now();

        hang_up(&mut ours, End::Disconnect).await;

        assert_eq!(t0.elapsed(), Duration::ZERO);
        assert_eq!(partner.recv().await, Received::Closed(Close::normal()));
    }

    fn queued(msg_id: u32, to: &str, at_bbs: &str, size: usize) -> TxEntry {
        let mut entry =
            urf_forward::test_util::tx_entry(msg_id, &format!("{msg_id}_N7LEM"), to, b"");
        entry.proposal.header.at_bbs = urf_mail::message::At::new(at_bbs);
        entry.proposal.size = size;
        entry
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_the_partner_refuses_leaves_its_queue_and_is_not_counted_as_delivered() {
        let (mut ours, mut partner) = linked(8);
        let Served { client, stores } = served();
        let fwd = client.forward();
        let remote = "VK2DOT".parse::<station::Id>().unwrap();
        let new = message::New {
            dst: urf_mail::message::testing::station("N7LEM", "GB7XYZ"),
            ..new_message(message::Type::Personal, "K1ABC", "N7LEM", "Hello", NOW)
        };
        let refused = stores.messages.create_message(new, "body").unwrap();
        stores.messages.enqueue_for_remotes(refused, vec![remote], NOW).unwrap();
        let queue = fwd.tx_queue(&remote).await.unwrap();
        assert_eq!(queue.iter().map(|entry| entry.msg_id).collect::<Vec<_>>(), [refused]);
        let partner = tokio::spawn(async move {
            partner.send(Bytes::from_static(b"[FBB-7.0.10-FHB$]\rVK2DOT BBS>\r")).await.unwrap();
            let mut got = Vec::new();
            while !got.windows(2).any(|w| w == b"F>") || !got.ends_with(b"\r") {
                match partner.recv().await {
                    Received::Data(d) => got.extend_from_slice(&d),
                    other => panic!("unexpected {other:?}"),
                }
            }
            partner.send(Bytes::from_static(b"FS -\rFF\r")).await.unwrap();
            let mut after = Vec::new();
            while !after.ends_with(b"FQ\r") {
                match partner.recv().await {
                    Received::Data(d) => after.extend_from_slice(&d),
                    other => panic!("unexpected {other:?}"),
                }
            }
            after
        });
        let mut ledger = Ledger::open(&queue);
        let phase = LinePhase::AwaitingSid(AwaitingSid::new_outgoing(
            &ForwardRemoteConfig::new(remote),
            queue,
        ));

        let end = run_phases(
            &fwd,
            (Vec::new(), Transition::Line(phase)),
            &remote,
            Caller::OverTheAir,
            &mut ours,
            &mut ledger,
            Vec::new(),
        )
        .await
        .unwrap();

        assert_eq!(end, End::PartnerDisconnects);
        assert_eq!(partner.await.unwrap(), b"FQ\r");
        assert_eq!(stores.messages.all_headers().unwrap().len(), 1);
        assert_eq!(stores.messages.pending_for_remote(&remote).unwrap(), []);
        assert_eq!(ledger.delivered, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_with_a_file_stays_queued_for_a_caller_that_takes_no_files() {
        keep_warnings();
        let (mut ours, mut partner) = linked(4);
        let Served { client, stores } = served();
        let fwd = client.forward();
        let remote = "VK2DOT-9".parse::<station::Id>().unwrap();
        let new = message::New {
            dst: urf_mail::message::testing::station("N7LEM", "GB7XYZ"),
            attachments: vec![Attachment::octet_stream("map.gif".into(), &b"GIF89a"[..])],
            ..new_message(message::Type::Personal, "K1ABC", "N7LEM", "Hello", NOW)
        };
        let with_a_file = stores.messages.create_message(new, "body").unwrap();
        stores.messages.enqueue_for_remotes(with_a_file, vec![remote], NOW).unwrap();
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        partner.send(Bytes::from_static(b"FF\r")).await.unwrap();
        let session = tokio::spawn(async move {
            answer(&fwd, &remote, Caller::OverTheAir, &mut ours, Some(Offer::to(None)), &theirs)
                .await
        });

        assert_eq!(partner.recv().await, Received::Data(Bytes::from_static(b"FQ\r")));
        partner.disconnect();
        assert_eq!(session.await.unwrap().unwrap(), End::PartnerDisconnects);
        assert_eq!(stores.messages.pending_for_remote(&remote).unwrap(), [with_a_file]);
        assert_eq!(
            warnings_about("VK2DOT-9"),
            ["Forward[VK2DOT-9]: message #1 stays queued: its files cannot go in this session"]
        );
        assert_eq!(client.hadr.destinations().await.unwrap(), []);
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_is_made_no_partners_offer_is_not_sent_what_waits_for_the_callsign() {
        let (mut ours, mut caller) = linked(4);
        let Served { client, stores } = served();
        let fwd = client.forward();
        let remote = "W1AW".parse::<station::Id>().unwrap();
        let new = new_message(message::Type::Personal, "K1ABC", "N7LEM", "Hello", NOW);
        let waiting = stores.messages.create_message(new, "body").unwrap();
        stores.messages.enqueue_for_remotes(waiting, vec![remote], NOW).unwrap();
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        caller.send(Bytes::from_static(b"FF\r")).await.unwrap();
        let session = tokio::spawn(async move {
            answer(&fwd, &remote, Caller::OverTheAir, &mut ours, None, &theirs).await
        });

        assert_eq!(caller.recv().await, Received::Data(Bytes::from_static(b"FQ\r")));
        caller.disconnect();
        assert_eq!(session.await.unwrap().unwrap(), End::PartnerDisconnects);
        assert_eq!(stores.messages.pending_for_remote(&remote).unwrap(), [waiting]);
    }

    #[test]
    fn the_ledger_counts_what_the_partner_took() {
        let queue = [
            queued(1, "W1AW", "gb7xyz", 100),
            queued(2, "K1ABC", "GB7XYZ", 250),
            queued(3, "VK2DOT", "", 40),
        ];
        let mut ledger = Ledger::open(&queue);
        ledger.taken(message::Id(2));
        ledger.taken(message::Id(3));
        ledger.taken(message::Id(9));
        assert_eq!(ledger.delivered, 290);
    }

    fn queue_messages(stores: &Stores, remote: station::Id, count: usize) -> Vec<message::Id> {
        let queue_one = |_| {
            let new = message::New {
                dst: urf_mail::message::testing::station("N7LEM", "GB7XYZ"),
                ..new_message(message::Type::Personal, "K1ABC", "N7LEM", "Hello", NOW)
            };
            let queued = stores.messages.create_message(new, "body").unwrap();
            stores.messages.enqueue_for_remotes(queued, vec![remote], NOW).unwrap();
            queued
        };
        (0..count).map(queue_one).collect()
    }

    async fn successes_and_failures(client: &Client) -> (u32, u32) {
        let destinations = client.hadr.destinations().await.unwrap();
        let [history] = &destinations[..] else { panic!("{destinations:?}") };
        let [partner] = &history.partners[..] else { panic!("{history:?}") };
        (partner.success_count, partner.fail_count)
    }

    #[tokio::test(start_paused = true)]
    async fn a_ledger_closed_before_the_session_ends_confirms_what_was_taken_and_records_nothing() {
        let Served { client, stores } = served();
        let fwd = client.forward();
        let remote = "VK2DOT".parse::<station::Id>().unwrap();
        let queued = queue_messages(&stores, remote, 2);
        let mut ledger = Ledger::open(&fwd.tx_queue(&remote).await.unwrap());
        ledger.taken(queued[0]);

        ledger.close(&fwd, &remote).await.unwrap();

        assert_eq!(stores.messages.pending_for_remote(&remote).unwrap(), queued[1..]);
        assert_eq!(client.hadr.destinations().await.unwrap(), []);
    }

    #[tokio::test(start_paused = true)]
    async fn a_receipt_that_cannot_be_confirmed_does_not_hold_back_the_others_of_its_line() {
        keep_warnings();
        let storage = tempfile::tempdir().unwrap();
        let (mut ours, mut partner) = linked(16);
        let Served { client, stores } = served_in(storage.path());
        let fwd = client.forward();
        let remote = "VK2DOT-11".parse::<station::Id>().unwrap();
        let queued = queue_messages(&stores, remote, 3);
        fail_to_confirm(storage.path(), queued[1]);
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        partner.send(Bytes::from_static(b"FF\rFS +++\rFF\r")).await.unwrap();
        let session = tokio::spawn(async move {
            answer(&fwd, &remote, Caller::OverTheAir, &mut ours, Some(Offer::to(None)), &theirs)
                .await
        });

        let mut heard = Vec::new();
        while !heard.ends_with(b"FQ\r") {
            match partner.recv().await {
                Received::Data(d) => heard.extend_from_slice(&d),
                other => panic!("unexpected {other:?}"),
            }
        }
        let unconfirmed = "Forward[VK2DOT-11]: confirming that #2 was sent: \
                           messagesd: database: the disk is full";
        assert_eq!(stores.messages.pending_for_remote(&remote).unwrap(), [queued[1]]);
        assert_eq!(warnings_about("VK2DOT-11"), [unconfirmed]);

        partner.disconnect();
        assert_eq!(session.await.unwrap().unwrap(), End::PartnerDisconnects);
        assert_eq!(stores.messages.pending_for_remote(&remote).unwrap(), [queued[1]]);
        assert_eq!(
            warnings_about("VK2DOT-11"),
            [
                unconfirmed,
                unconfirmed,
                "Forward[VK2DOT-11]: telling messagesd how the session ended: \
                 1 message(s) are not confirmed"
            ]
        );
        assert_eq!(successes_and_failures(&client).await, (1, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn closing_a_ledger_confirms_what_it_can_and_says_how_many_it_could_not() {
        keep_warnings();
        let storage = tempfile::tempdir().unwrap();
        let Served { client, stores } = served_in(storage.path());
        let fwd = client.forward();
        let remote = "VK2DOT-12".parse::<station::Id>().unwrap();
        let queued = queue_messages(&stores, remote, 3);
        fail_to_confirm(storage.path(), queued[1]);
        let mut ledger = Ledger::open(&fwd.tx_queue(&remote).await.unwrap());
        for &msg_id in &queued {
            ledger.taken(msg_id);
        }

        let closed = ledger.close(&fwd, &remote).await;

        assert_eq!(closed.unwrap_err().to_string(), "1 message(s) are not confirmed");
        assert_eq!(stores.messages.pending_for_remote(&remote).unwrap(), [queued[1]]);
        assert_eq!(
            warnings_about("VK2DOT-12"),
            ["Forward[VK2DOT-12]: confirming that #2 was sent: \
              messagesd: database: the disk is full"]
        );
    }

    struct Called {
        end: Result<End, Error>,
        sent: Vec<u8>,
        history: Vec<DestinationHistory>,
    }

    async fn called(
        queue: Vec<TxEntry>,
        heard: Vec<Received>,
        hang_up: bool,
        idle: Duration,
    ) -> Called {
        called_over(pair(16), queue, heard, hang_up, idle).await
    }

    async fn called_over(
        (near, mut far): (Circuit, Circuit),
        queue: Vec<TxEntry>,
        heard: Vec<Received>,
        hang_up: bool,
        idle: Duration,
    ) -> Called {
        let (sender, _unread) = near.split();
        let (tx, rx) = mpsc::channel(heard.len().max(1));
        for received in heard {
            tx.send(received).await.unwrap();
        }
        let _held = (!hang_up).then_some(tx);
        let near = Circuit::new(sender, Box::new(urf::circuit::testing::Scripted(rx)));
        let mut ours = CircuitLink::new(near, idle);
        let Served { client: messagesd, stores } = served();
        for entry in &queue {
            let header = &entry.proposal.header;
            let dst =
                message::Destination::Station { to: header.to.clone(), at: header.at_bbs.clone() };
            let new = message::New {
                dst,
                ..new_message(header.msg_type, "K1ABC", "K1ABC", "Hello", NOW)
            };
            assert_eq!(stores.messages.create_message(new, "").unwrap(), entry.msg_id);
        }
        let fwd = messagesd.forward();
        let partner = ForwardRemoteConfig::new("VK2DOT".parse::<station::Id>().unwrap());
        let mut ledger = Ledger::open(&queue);
        let outcome = call(&fwd, &mut ours, &partner, queue, &mut ledger, Vec::new()).await;
        let end = finish(&mut ours, &mut ledger, outcome).await;
        ledger.close(&fwd, &partner.id).await.unwrap();
        drop(ours);
        let mut sent = Vec::new();
        while let Received::Data(data) = far.recv().await {
            sent.extend_from_slice(&data);
        }
        Called { end, sent, history: messagesd.hadr.destinations().await.unwrap() }
    }

    fn never_tried() -> PartnerStats {
        PartnerStats {
            id: "VK2DOT".parse::<station::Id>().unwrap(),
            avg_rtt: Duration::ZERO,
            success_count: 0,
            fail_count: 0,
            total_bytes: 0,
            hops: 0,
        }
    }

    fn gb7xyz_through(partner: PartnerStats) -> DestinationHistory {
        DestinationHistory { dst: "GB7XYZ".into(), partners: vec![partner], selected_partner: None }
    }

    fn greeting() -> Received {
        Received::Data(Bytes::from_static(b"[FBB-7.0.10-FHB$]\rVK2DOT BBS>\r"))
    }

    fn reset() -> urf::circuit::Reset {
        urf::circuit::Reset { reason: urf::circuit::ResetReason::Remote, detail: "SABM".to_owned() }
    }

    fn cut_off() -> [(Received, Gone); 3] {
        [
            (Received::Reset(reset()), Gone::Reset(reset())),
            (
                Received::Lost(urf::circuit::Loss::Reassembly),
                Gone::Lost(urf::circuit::Loss::Reassembly),
            ),
            (Received::Closed(Close::normal()), Gone::HungUp),
        ]
    }

    #[tokio::test]
    async fn a_forward_ends_on_a_reset_a_loss_or_a_close_and_passes_a_terminal_setting_over() {
        let terminal = || Received::Terminal(urf::circuit::Terminal::Binary(false));
        for (ending, why) in cut_off() {
            let heard = vec![terminal(), greeting(), ending, greeting()];
            let Called { end, sent, .. } = called(vec![], heard, false, BBS_IDLE_TIME).await;
            assert!(matches!(&end, Err(Error::Gone(gone)) if *gone == why), "{end:?}");
            assert_eq!(
                String::from_utf8(sent).unwrap(),
                format!("[ubb-{}-FHB$]\rFF\r", env!("CARGO_PKG_VERSION"))
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_that_is_cut_off_is_recorded_as_failed() {
        for (ending, why) in cut_off() {
            let queue = vec![queued(1, "N7LEM", "GB7XYZ", 100)];
            let Called { history, .. } =
                called(queue, vec![greeting(), ending], false, BBS_IDLE_TIME).await;
            let failed = PartnerStats { fail_count: 1, ..never_tried() };
            assert_eq!(history, [gb7xyz_through(failed)], "{why}");
        }
    }

    fn by_packetd() -> [Close; 2] {
        [Reason::DaemonShutdown, Reason::DaemonFailure]
            .map(|reason| Close { reason, detail: String::new() })
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_whose_circuit_packetd_itself_ends_is_not_recorded() {
        for close in by_packetd() {
            let queue = vec![queued(1, "N7LEM", "GB7XYZ", 100)];
            let heard = vec![greeting(), Received::Closed(close.clone())];
            let Called { history, .. } = called(queue, heard, false, BBS_IDLE_TIME).await;
            assert_eq!(history, [], "{close}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_send_that_fails_says_why_the_circuit_ended() {
        for close in by_packetd() {
            let (mut ours, partner) = linked(4);
            partner.send(Bytes::from_static(b"unread")).await.unwrap();
            partner.sender().close(close.clone());
            let gone = ours.send(Bytes::from_static(b"FF\r")).await.unwrap_err();
            assert_eq!(gone.to_string(), format!("packetd ended the circuit: {close}"));
        }
        let (mut ours, partner) = linked(4);
        partner.disconnect();
        assert_eq!(ours.send(Bytes::from_static(b"FF\r")).await, Err(Gone::HungUp));
    }

    #[tokio::test(start_paused = true)]
    async fn an_answered_session_whose_sids_allow_no_compressed_forwarding_says_so_and_failed() {
        let (mut ours, mut partner) = linked(4);
        let Served { client, stores } = served();
        let fwd = client.forward();
        let remote = "VK2DOT".parse::<station::Id>().unwrap();
        let new = message::New {
            dst: urf_mail::message::testing::station("N7LEM", "GB7XYZ"),
            ..new_message(message::Type::Personal, "K1ABC", "N7LEM", "Hello", NOW)
        };
        let queued = stores.messages.create_message(new, "body").unwrap();
        stores.messages.enqueue_for_remotes(queued, vec![remote], NOW).unwrap();
        let theirs = sid::parse_sid("[XYZ-1.0-H$]").unwrap();

        let end =
            answer(&fwd, &remote, Caller::OverTheAir, &mut ours, Some(Offer::to(None)), &theirs)
                .await;

        assert_eq!(
            end.unwrap_err().to_string(),
            "protocol error: the partner's SID offers no compressed forwarding"
        );
        assert_eq!(
            read_to_close(&mut partner).await,
            b"*** the partner's SID offers no compressed forwarding\r"
        );
        let failed = PartnerStats { fail_count: 1, ..never_tried() };
        assert_eq!(client.hadr.destinations().await.unwrap(), [gb7xyz_through(failed)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_is_proposed_no_more_at_once_than_the_largest_block_in_its_offer() {
        let (mut ours, mut partner) = linked(4);
        let Served { client, stores } = served();
        let fwd = client.forward();
        let remote = "VK2DOT".parse::<station::Id>().unwrap();
        for bid in ["1_K1ABC", "2_K1ABC"] {
            let new = message::New {
                dst: urf_mail::message::testing::station("N7LEM", "GB7XYZ"),
                bid: message::Bid::new(bid),
                ..new_message(message::Type::Personal, "K1ABC", "N7LEM", "Hello", NOW)
            };
            let queued = stores.messages.create_message(new, "body").unwrap();
            stores.messages.enqueue_for_remotes(queued, vec![remote], NOW).unwrap();
        }
        let offer = Offer { max_block_size: 1, ..Offer::to(None) };
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        partner.send(Bytes::from_static(b"FF\r")).await.unwrap();
        let answering = async move {
            answer(&fwd, &remote, Caller::OverTheAir, &mut ours, Some(offer), &theirs).await
        };
        tokio::spawn(answering);

        let mut said = String::new();
        while !said.contains("F>") {
            match partner.recv().await {
                Received::Data(d) => said.push_str(std::str::from_utf8(&d).unwrap()),
                other => panic!("unexpected {other:?}"),
            }
        }
        let proposals = said.split('\r').filter(|line| line.starts_with("FB "));
        let bids: Vec<&str> = proposals.filter_map(|line| line.split(' ').nth(5)).collect();
        assert_eq!(bids, ["1_K1ABC"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_that_the_partner_ends_with_fq_is_recorded_as_delivered() {
        let queue = vec![queued(1, "N7LEM", "GB7XYZ", 100)];
        let quits = Received::Data(Bytes::from_static(b"FS -\rFQ\r"));
        let Called { end, history, .. } =
            called(queue, vec![greeting(), quits], false, BBS_IDLE_TIME).await;
        assert!(matches!(end, Ok(End::Disconnect)), "{end:?}");
        let delivered = PartnerStats { success_count: 1, ..never_tried() };
        assert_eq!(history, [gb7xyz_through(delivered)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_session_counts_only_for_the_messages_that_the_partner_answered_for() {
        for (answers, counted) in [
            ("FS +\rFQ\r", Some(100)),
            ("FS -\rFQ\r", Some(0)),
            ("FS =\rFQ\r", Some(0)),
            ("FS\rFQ\r", None),
        ] {
            let queue = vec![queued(1, "N7LEM", "GB7XYZ", 100), queued(2, "N7LEM", "GB7ABC", 100)];
            let heard = vec![greeting(), Received::Data(Bytes::from(answers))];
            let Called { end, history, .. } = called(queue, heard, false, BBS_IDLE_TIME).await;
            assert!(matches!(end, Ok(End::Disconnect)), "{end:?}");
            let delivered = counted.map(|total_bytes| {
                gb7xyz_through(PartnerStats { success_count: 1, total_bytes, ..never_tried() })
            });
            assert_eq!(history, Vec::from_iter(delivered), "{answers:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_whose_answers_cannot_be_read_is_told_so_and_let_go_at_once() {
        let started = Instant::now();
        let queue = vec![queued(1, "N7LEM", "GB7XYZ", 100)];
        let unreadable = Received::Data(Bytes::from_static(b"FS ?\r"));
        let Called { end, sent, .. } =
            called(queue, vec![greeting(), unreadable], false, BBS_IDLE_TIME).await;
        assert_eq!(
            end.unwrap_err().to_string(),
            r#"protocol error: cannot read the answers in "FS ?""#
        );
        assert!(sent.ends_with(b"\r*** cannot read the answers in \"FS ?\"\r"));
        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_whose_line_does_not_end_is_told_so_and_let_go() {
        let started = Instant::now();
        let queue = vec![queued(1, "N7LEM", "GB7XYZ", 100)];
        let unended = Received::Data(Bytes::from(vec![b'a'; 1025]));
        let Called { end, sent, .. } =
            called(queue, vec![greeting(), unended], false, BBS_IDLE_TIME).await;
        assert_eq!(
            end.unwrap_err().to_string(),
            "protocol error: a line is longer than 1024 octets"
        );
        assert!(sent.ends_with(b"\r*** a line is longer than 1024 octets\r"));
        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn a_forward_that_hears_nothing_for_its_idle_time_hangs_up_and_is_recorded_as_failed() {
        let idle = Duration::from_secs(300);
        let queue = vec![queued(1, "N7LEM", "GB7XYZ", 100)];
        let Called { end, history, .. } = called(queue, vec![], false, idle).await;
        assert!(matches!(&end, Err(Error::Gone(gone)) if *gone == Gone::Silent(idle)), "{end:?}");
        let failed = PartnerStats { fail_count: 1, avg_rtt: idle, ..never_tried() };
        assert_eq!(history, [gb7xyz_through(failed)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_takes_nothing_is_given_up_on_at_the_limit_and_recorded_as_failed() {
        let idle = Duration::from_secs(300);
        let queue = vec![queued(1, "N7LEM", "GB7XYZ", 100)];
        let (near, far) = pair(1);
        near.send(Bytes::from_static(b"unread")).await.unwrap();
        let called = called_over((near, far), queue, vec![greeting()], false, idle);
        let Called { end, sent, history } =
            tokio::time::timeout(Duration::from_secs(3600), called).await.expect("it gives up");
        assert!(matches!(&end, Err(Error::Gone(gone)) if *gone == Gone::Silent(idle)), "{end:?}");
        assert_eq!(sent, b"unread");
        let failed = PartnerStats { fail_count: 1, avg_rtt: idle, ..never_tried() };
        assert_eq!(history, [gb7xyz_through(failed)]);
    }
}
