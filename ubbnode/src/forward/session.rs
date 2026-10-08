// SPDX-License-Identifier: ISC

//! Forward session async task — drives typestate phases via decomposed handles.
//!
//! Spawned when a forward timer fires for a remote. Connects via L4,
//! runs the FBB protocol state machine, dispatches actions (store messages,
//! mark forwarded) through the decomposed handles.

use bytes::Bytes;
use jiff::Timestamp;
use tokio::time::{Duration, Instant, sleep};

use std::borrow::Cow;
use std::sync::Arc;

use crate::forward::service::ForwardError;

use crate::forward::service::ForwardHandle;
use crate::mail::Delivery;
use crate::mail::Rejection;
use crate::mail::fbb::HANGUP_WAIT;
use crate::mail::fbb::sid::SidFlags;
use crate::mail::fbb::take_line;
use crate::mail::script::Script;
use crate::mail::script::ScriptFlags;
use crate::mail::script::executor::Running;
use crate::mail::script::parse_script;
use crate::mail::session::AwaitingSid;
use crate::mail::session::BinaryPhase;
use crate::mail::session::End;
use crate::mail::session::FwdAction;
use crate::mail::session::LinePhase;
use crate::mail::session::Transition;
use crate::mail::session::TxEntry;
use crate::types::fwd_history::Outcome;
use urf::circuit;
use urf::circuit::Circuit;
use urf::circuit::Loss;
use urf::circuit::Received;
use urf::circuit::Reset;
use urf::transport::Connector;
use urf::transport::Endpoint;
use urf::types::config::ForwardRemoteConfig;
use urf::types::config::Forwarding;
use urf::types::message;
use urf::types::station;

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Transport(#[from] urf::circuit::Error),
    #[error(transparent)]
    Forward(#[from] ForwardError),
    #[error("protocol error: {0}")]
    Session(#[from] crate::mail::session::Error),
    #[error("script: {0}")]
    Script(String),
    #[error("link reset {0} during script")]
    ScriptReset(Reset),
    #[error("data lost ({0}) during script")]
    ScriptLost(Loss),
    #[error("disconnected during script")]
    ScriptDisconnected,
    #[error("the script did not finish within {0:?}")]
    ScriptTimeout(Duration),
}

pub(crate) struct Ledger {
    started: tokio::time::Instant,
    destinations: Vec<message::At>,
    sizes: std::collections::HashMap<message::Id, u64>,
    delivered: u64,
}

impl Ledger {
    pub(crate) fn open(tx_queue: &[TxEntry]) -> Self {
        let mut destinations: Vec<message::At> = tx_queue
            .iter()
            .map(|entry| {
                let proposal = &entry.proposal;
                proposal.at_bbs.as_deref().unwrap_or(&proposal.to)
            })
            .filter_map(message::At::new)
            .collect();
        destinations.sort();
        destinations.dedup();
        Self {
            started: tokio::time::Instant::now(),
            destinations,
            sizes: tx_queue
                .iter()
                .map(|entry| (entry.msg_id, entry.proposal.size as u64))
                .collect(),
            delivered: 0,
        }
    }

    pub(crate) fn taken(&mut self, msg_id: message::Id) {
        self.delivered += self.sizes.get(&msg_id).copied().unwrap_or(0);
    }

    pub(crate) async fn close(self, fwd: &ForwardHandle, remote: &station::Id, complete: bool) {
        if self.destinations.is_empty() {
            return;
        }
        let rtt = self.started.elapsed();
        let outcome = if complete {
            Outcome::Delivered { rtt, bytes: self.delivered }
        } else {
            Outcome::Failed { rtt }
        };
        if let Err(e) = fwd.session_ended(remote, self.destinations, outcome).await {
            log::warn!("Forward[{remote}]: telling the forward task how the session ended: {e}");
        }
    }
}

const BBS_IDLE_TIME: Duration = Duration::from_secs(900);

/// Run an outgoing forward session to a remote.
///
/// Connects to `endpoint` through the protocol engine, optionally runs
/// a connect script for multi-hop routing, then exchanges FBB protocol
/// and disconnects.  Store mutations go through the `ForwardHandle`.
pub(crate) async fn run_forward_session(
    connector: Arc<dyn Connector>,
    fwd: ForwardHandle,
    remote: station::Id,
    endpoint: Endpoint,
    partner: Arc<ForwardRemoteConfig>,
    tx_queue: Vec<TxEntry>,
    now: Timestamp,
) {
    let dst = endpoint.to_string();
    let mut ledger = Ledger::open(&tx_queue);
    log::info!(
        "Forward[{}]: connecting to {} ({} messages queued, script={} lines)",
        remote,
        dst,
        tx_queue.len(),
        partner.connect_script.len(),
    );

    // Open the connection through the protocol engine.
    let mut circuit = match connector.connect(endpoint).await {
        Ok(established) => {
            log::info!("Forward[{remote}]: connected to {dst}");
            established.circuit
        }
        Err(e) => {
            log::warn!("Forward[{remote}]: connect to {dst} failed: {e}");
            ledger.close(&fwd, &remote, false).await;
            return;
        }
    };
    let l4 = &mut circuit;

    // Run connect script if present
    let mut tx_queue = tx_queue;
    let mut partner = Cow::Borrowed(&*partner);
    let mut idle = Some(BBS_IDLE_TIME);
    if !partner.connect_script.is_empty() {
        let script =
            run_script_phase(&remote, &partner.connect_script, l4, connector.as_ref(), now);
        let outcome = match tokio::time::timeout(partner.con_timeout, script).await {
            Ok(outcome) => outcome,
            Err(_) => Err(Error::ScriptTimeout(partner.con_timeout)),
        };
        match outcome {
            Ok(flags) => {
                log::info!("Forward[{remote}]: script completed, flags={flags:?}");
                if flags.text_forwarding {
                    partner.to_mut().forwarding = Forwarding::Mbl { ctrl_z: false };
                }
                idle = flags.idle_time.or(idle);
                // Apply msg_filter to TX queue
                if let Some(ref filter) = flags.msg_filter {
                    tx_queue.retain(|entry| filter.allows(entry.proposal.msg_type));
                }
            }
            Err(e) => {
                log::warn!("Forward[{remote}]: script failed: {e}");
                l4.disconnect();
                ledger.close(&fwd, &remote, false).await;
                return;
            }
        }
    }

    if let Err(e) = fwd.reached(&remote).await {
        log::warn!("Forward[{remote}]: telling the forward task the partner was reached: {e}");
    }

    // Create and start the forward session state machine.
    let session = AwaitingSid::new_outgoing(&partner, tx_queue);
    let actions = session.on_connected();
    if let Err(e) = dispatch_fwd_actions(&fwd, actions, &remote, l4, &mut ledger).await {
        log::warn!("Forward[{remote}]: dispatch error: {e}");
        l4.disconnect();
        ledger.close(&fwd, &remote, false).await;
        return;
    }

    let phase = LinePhase::AwaitingSid(session);
    let (end, complete) = match run_phases(&fwd, phase, &remote, l4, &mut ledger, idle).await {
        Ok(end) => (end, true),
        Err(e) => {
            log::warn!("Forward[{remote}]: session error: {e}");
            (End::Disconnect, false)
        }
    };

    hang_up(l4, end).await;
    ledger.close(&fwd, &remote, complete).await;
    log::info!("Forward[{remote}]: session with {dst} complete");
}

pub(crate) trait Link: Send {
    fn recv(
        &mut self,
    ) -> impl std::future::Future<Output = Result<Received, circuit::Error>> + Send;
    fn send(
        &mut self,
        data: Bytes,
    ) -> impl std::future::Future<Output = Result<(), circuit::Error>> + Send;
    fn close(&mut self) -> impl std::future::Future<Output = ()> + Send;
}

impl Link for Circuit {
    async fn recv(&mut self) -> Result<Received, circuit::Error> {
        Self::recv(self).await
    }

    async fn send(&mut self, data: Bytes) -> Result<(), circuit::Error> {
        Self::send(self, data).await
    }

    async fn close(&mut self) {
        self.disconnect();
    }
}

pub(crate) async fn answer<L: Link>(
    fwd: &ForwardHandle,
    remote: &station::Id,
    l4: &mut L,
    ours: &SidFlags,
    theirs: &SidFlags,
    idle: Option<Duration>,
) -> Result<End, Error> {
    let tx_queue = fwd.tx_queue(remote).await?;
    let partner = fwd.partner(remote).await?;
    let mut ledger = Ledger::open(&tx_queue);
    let phase =
        LinePhase::answering(*ours, *theirs, tx_queue, partner.as_ref().map(|p| &*p.config))?;
    let outcome = run_phases(fwd, phase, remote, l4, &mut ledger, idle).await;
    let (end, complete) = match &outcome {
        Ok(end) => (*end, true),
        Err(_) => (End::Disconnect, false),
    };
    hang_up(l4, end).await;
    ledger.close(fwd, remote, complete).await;
    outcome
}

pub(crate) async fn hang_up<L: Link>(l4: &mut L, end: End) {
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
    phase: LinePhase,
    remote: &station::Id,
    l4: &mut L,
    ledger: &mut Ledger,
    idle: Option<Duration>,
) -> Result<End, Error> {
    let mut phase = Phase::Line(phase);
    let mut buf: Vec<u8> = Vec::new();

    loop {
        let Some(data) = next_data(l4, remote, idle).await else {
            return Ok(End::Disconnect);
        };
        buf.extend_from_slice(&data);

        loop {
            let binary = matches!(phase, Phase::Binary(_));
            let (mut actions, mut next) = match phase {
                Phase::Line(lp) => {
                    if let Some(line) = take_line(&mut buf) {
                        lp.process_line(&line)
                    } else {
                        phase = Phase::Line(lp);
                        break;
                    }
                }
                Phase::Binary(bp) => {
                    if buf.is_empty() {
                        phase = Phase::Binary(bp);
                        break;
                    }
                    bp.process_data(&mut buf)
                }
            };
            phase = loop {
                dispatch_fwd_actions(fwd, actions, remote, l4, ledger).await?;
                match next {
                    Transition::Line(lp) => break Phase::Line(lp),
                    Transition::Binary(bp) => break Phase::Binary(bp),
                    Transition::Decide(deciding) => {
                        let dispositions = fwd.dispositions(deciding.proposals().to_vec()).await?;
                        (actions, next) = deciding.decide(dispositions);
                    }
                    Transition::Done(end) => return Ok(end),
                }
            };
            if binary && matches!(phase, Phase::Binary(_)) {
                break;
            }
        }
    }
}

async fn next_data<L: Link>(
    l4: &mut L,
    remote: &station::Id,
    idle: Option<Duration>,
) -> Option<Bytes> {
    loop {
        let received = match idle {
            Some(idle) => {
                if let Ok(received) = tokio::time::timeout(idle, l4.recv()).await {
                    received
                } else {
                    log::warn!("Forward[{remote}]: nothing heard for {idle:?}; hanging up");
                    return None;
                }
            }
            None => l4.recv().await,
        };
        match received {
            Ok(Received::Data(data)) => return Some(data),
            Ok(Received::Reset(reset)) => {
                log::warn!("Forward[{remote}]: link reset {reset}; the transfer cannot go on");
                return None;
            }
            Ok(Received::Lost(loss)) => {
                log::warn!("Forward[{remote}]: data lost ({loss}); the transfer cannot go on");
                return None;
            }
            Ok(Received::Terminal(_)) => {}
            Ok(Received::Closed(_)) | Err(_) => return None,
        }
    }
}

/// Run the connect script phase, sending what the script says and
/// answering what it waits for.
///
/// Returns the accumulated `ScriptFlags` on success, or an `Error` on failure.
async fn run_script_phase(
    remote: &station::Id,
    script_lines: &[String],
    l4: &mut Circuit,
    connector: &dyn Connector,
    started_at: Timestamp,
) -> Result<ScriptFlags, Error> {
    let started = Instant::now();
    let now = || started_at + started.elapsed();
    let mut line_buf = Vec::new();
    let (sends, mut running) = Script::new(parse_script(script_lines)).start(now());
    send_all(l4, sends).await?;
    loop {
        running = match running {
            Running::Done(flags) => return Ok(flags),
            Running::Failed(reason) => return Err(Error::Script(reason)),
            Running::Retry { delay, script } => {
                log::info!("Forward[{remote}]: script starts over in {}s", delay.as_secs());
                wait(l4, delay, &mut line_buf).await?;
                line_buf.clear();
                let (sends, next) = script.start(now());
                send_all(l4, sends).await?;
                next
            }
            Running::Paused { delay, then } => {
                wait(l4, delay, &mut line_buf).await?;
                let (sends, next) = then.elapsed();
                send_all(l4, sends).await?;
                next
            }
            Running::Interlocked { port, then } => {
                let busy = port_busy(connector, port).await;
                log::debug!("interlock on port {port}: {}", if busy { "busy" } else { "free" });
                if busy {
                    then.busy()
                } else {
                    let (sends, next) = then.free();
                    send_all(l4, sends).await?;
                    next
                }
            }
            Running::AwaitingLine(waiting) => match take_line(&mut line_buf) {
                Some(line) => {
                    log::debug!("Forward[{remote}]: script rx: {line}");
                    let (sends, next) = waiting.line(&line);
                    send_all(l4, sends).await?;
                    next
                }
                None => {
                    script_heard(l4.recv().await, &mut line_buf)?;
                    Running::AwaitingLine(waiting)
                }
            },
        };
    }
}

async fn send_all<L: Link>(l4: &mut L, sends: Vec<Vec<u8>>) -> Result<(), Error> {
    for data in sends {
        l4.send(Bytes::from(data)).await?;
    }
    Ok(())
}

async fn wait(l4: &mut Circuit, delay: Duration, line_buf: &mut Vec<u8>) -> Result<(), Error> {
    let over = sleep(delay);
    tokio::pin!(over);
    loop {
        tokio::select! {
            () = &mut over => return Ok(()),
            received = l4.recv() => script_heard(received, line_buf)?,
        }
    }
}

fn script_heard(
    received: Result<Received, urf::circuit::Error>,
    line_buf: &mut Vec<u8>,
) -> Result<(), Error> {
    match received {
        Ok(Received::Data(data)) => {
            line_buf.extend_from_slice(&data);
            Ok(())
        }
        Ok(Received::Reset(reset)) => Err(Error::ScriptReset(reset)),
        Ok(Received::Lost(loss)) => Err(Error::ScriptLost(loss)),
        Ok(Received::Terminal(_)) => Ok(()),
        Ok(Received::Closed(_)) | Err(_) => Err(Error::ScriptDisconnected),
    }
}

async fn port_busy(connector: &dyn Connector, port: urf::types::port::Num) -> bool {
    let ports = connector.ports();
    match connector.status().await {
        Ok(status) => status.circuits.iter().any(|circuit| {
            circuit
                .port
                .as_ref()
                .and_then(|name| urf::transport::numbered(&ports, name))
                .is_some_and(|num| num == port)
        }),
        Err(e) => {
            log::warn!("interlock on port {port}: the engine did not answer: {e}");
            true
        }
    }
}

async fn dispatch_fwd_actions<L: Link>(
    fwd: &ForwardHandle,
    actions: Vec<FwdAction>,
    remote: &station::Id,
    l4: &mut L,
    ledger: &mut Ledger,
) -> Result<(), Error> {
    for action in actions {
        match action {
            FwdAction::Send(data) => {
                l4.send(Bytes::from(data)).await?;
            }
            FwdAction::StoreMessage(delivery) => store(fwd, delivery, remote).await?,
            FwdAction::MarkForwarded { msg_id } => {
                ledger.taken(msg_id);
                let _ = fwd.confirm_sent(msg_id, *remote).await;
            }
            FwdAction::MarkRefused { msg_id } => {
                let _ = fwd.confirm_sent(msg_id, *remote).await;
            }
            FwdAction::Error(e) => return Err(e.into()),
        }
    }
    Ok(())
}

async fn store(fwd: &ForwardHandle, delivery: Delivery, remote: &station::Id) -> Result<(), Error> {
    let (from, to) = (delivery.from.clone(), delivery.dst.clone());
    match fwd.receive_message(delivery).await {
        Ok(msg_id) => {
            log::info!("Forward[{remote}]: stored message #{msg_id} from {from} to {to}");
        }
        Err(ForwardError::Rejected(
            refusal @ (Rejection::Filtered | Rejection::DuplicateBid(_)),
        )) => {
            log::info!("Forward[{remote}]: store refused: {refusal}");
        }
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    use crate::forward::service::ForwardCommand;
    use crate::mail::fbb::lzhuf;
    use crate::mail::fbb::proposal::Disposition;
    use crate::mail::fbb::sid;
    use crate::mail::fbb::transfer;
    use urf::circuit::Close;
    use urf::circuit::pair;
    use urf::store::StoreError;
    use urf::transport::Unattached;
    use urf::types::message;

    type Recorded = (Vec<String>, Vec<message::Id>);

    /// A forward handle whose task accepts every proposal and records
    /// the BIDs of the messages it is given, until the handle is dropped.
    fn recording_forward() -> (ForwardHandle, tokio::task::JoinHandle<Recorded>) {
        storing(|| Ok(message::Id(2)))
    }

    fn storing(
        store: impl Fn() -> Result<message::Id, Rejection> + Send + 'static,
    ) -> (ForwardHandle, tokio::task::JoinHandle<Recorded>) {
        let (tx, mut rx) = mpsc::channel(4);
        let stored = tokio::spawn(async move {
            let mut bids = Vec::new();
            let mut confirmed = Vec::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    ForwardCommand::Dispositions { proposals, reply } => {
                        let _ = reply.send(vec![Disposition::Accept; proposals.len()]);
                    }
                    ForwardCommand::ReceiveMessage { delivery, reply } => {
                        let _ = reply.send(store());
                        bids.push(delivery.bid.map_or_else(String::new, |bid| bid.to_string()));
                    }
                    ForwardCommand::ConfirmSent { msg_id, .. } => confirmed.push(msg_id),
                    ForwardCommand::TxQueue { reply, .. } => {
                        let _ = reply.send(Ok(Vec::new()));
                    }
                    ForwardCommand::Partner { reply, .. } => {
                        let _ = reply.send(Ok(None));
                    }
                    ForwardCommand::Reached { .. } => {}
                    ForwardCommand::SessionEnded { reply, .. } => {
                        let _ = reply.send(());
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            (bids, confirmed)
        });
        (ForwardHandle::new(tx), stored)
    }

    #[tokio::test(start_paused = true)]
    async fn an_outgoing_session_hangs_up_on_a_partner_silent_for_fifteen_minutes() {
        let (calls_tx, mut calls) = mpsc::channel(1);
        let connector = Arc::new(crate::test_helpers::Double::answering(calls_tx));
        let (fwd, _stored) = recording_forward();
        let remote = station::Id::parse("VK2DOT").unwrap();
        let endpoint = Endpoint::Netrom { dst: remote, user: remote };
        let started = Instant::now();
        let session = tokio::spawn(run_forward_session(
            connector,
            fwd,
            remote,
            endpoint,
            Arc::new(ForwardRemoteConfig::new(remote)),
            Vec::new(),
            Timestamp::UNIX_EPOCH,
        ));
        let (_, mut partner) = calls.recv().await.unwrap();
        partner.send(Bytes::from_static(b"[FBB-7.0.10-FHB$]\rN7LEM BBS> ")).await.unwrap();

        let ended = loop {
            match tokio::time::timeout(Duration::from_secs(3600), partner.recv()).await {
                Ok(Ok(Received::Data(_))) => {}
                Ok(Ok(Received::Closed(_))) => break Some(started.elapsed()),
                other => panic!("unexpected {other:?}"),
            }
        };
        tokio::time::timeout(Duration::from_secs(60), session).await.unwrap().unwrap();
        assert_eq!(ended, Some(Duration::from_secs(900)));
    }

    #[tokio::test(start_paused = true)]
    async fn an_answering_session_says_fq_to_a_partner_with_nothing_and_waits_for_it_to_hang_up() {
        let (mut ours, mut partner) = pair(4);
        let (fwd, _stored) = recording_forward();
        let remote = station::Id::parse("VK2DOT").unwrap();
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        partner.send(Bytes::from_static(b"FF\r")).await.unwrap();
        let session = tokio::spawn(async move {
            let end =
                answer(&fwd, &remote, &mut ours, &SidFlags::offered_to(None), &theirs, None).await;
            drop(fwd);
            end
        });

        assert_eq!(partner.recv().await, Ok(Received::Data(Bytes::from_static(b"FQ\r"))));
        partner.disconnect();
        assert_eq!(session.await.unwrap().unwrap(), End::PartnerDisconnects);
    }

    /// Everything the partner reads until the session is closed.
    async fn read_to_close(partner: &mut Circuit) -> Vec<u8> {
        let mut got = Vec::new();
        loop {
            match partner.recv().await {
                Ok(Received::Data(d)) => got.extend_from_slice(&d),
                Ok(Received::Closed(_)) => return got,
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_hang_up_during_a_pause_ends_the_script_at_once() {
        let (mut ours, partner) = pair(4);
        let script = ["C RELAY".to_owned(), "PAUSE 30".to_owned(), "C W1AW".to_owned()];
        let began = Instant::now();
        let remote = station::Id::parse("W1AW").unwrap();
        let phase = run_script_phase(
            &remote,
            &script,
            &mut ours,
            &Unattached,
            Timestamp::constant(12 * 3600, 0),
        );
        partner.disconnect();
        assert!(matches!(phase.await, Err(Error::ScriptDisconnected)));
        assert_eq!(began.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn a_pause_keeps_what_the_link_says_for_the_next_wait() {
        let (mut ours, mut partner) = pair(4);
        let script = ["C RELAY".to_owned(), "PAUSE 30".to_owned(), "C W1AW".to_owned()];
        partner.send(Bytes::from_static(b"*** CONNECTED to W1AW\r")).await.unwrap();
        let flags = run_script_phase(
            &station::Id::parse("W1AW").unwrap(),
            &script,
            &mut ours,
            &Unattached,
            Timestamp::constant(12 * 3600, 0),
        )
        .await
        .unwrap();
        assert_eq!(flags, ScriptFlags::default());
        let Ok(Received::Data(sent)) = partner.recv().await else { panic!("no line") };
        assert_eq!(sent, Bytes::from_static(b"C W1AW\r"));
    }

    #[tokio::test(start_paused = true)]
    async fn the_partners_ff_in_the_same_chunk_as_the_last_body_is_heard() {
        let (mut ours, mut partner) = pair(8);
        let (fwd, stored) = recording_forward();
        let remote = station::Id::parse("VK2DOT").unwrap();
        let partner = tokio::spawn(async move {
            partner
                .send(Bytes::from_static(
                    b"[FBB-7.0.10-FHB$]\rFB P VK2DOT NOAM N7LEM BID456 4 0\rF> 21\r",
                ))
                .await
                .unwrap();
            let mut got = Vec::new();
            while !got.ends_with(b"FS +\r") {
                match partner.recv().await {
                    Ok(Received::Data(d)) => got.extend_from_slice(&d),
                    other => panic!("unexpected {other:?}"),
                }
            }
            let mut chunk = transfer::encode(
                "Fifth try",
                &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(),
                0,
            )
            .unwrap();
            chunk.extend_from_slice(b"FF\r");
            partner.send(Bytes::from(chunk)).await.unwrap();
            read_to_close(&mut partner).await
        });
        let phase = LinePhase::AwaitingSid(AwaitingSid::new_outgoing(
            &ForwardRemoteConfig::new(station::Id::parse("VK2DOT").unwrap()),
            vec![],
        ));

        let end = tokio::time::timeout(
            Duration::from_secs(60),
            run_phases(&fwd, phase, &remote, &mut ours, &mut Ledger::open(&[]), None),
        )
        .await
        .expect("the session must not wait for a line it already has")
        .unwrap();
        hang_up(&mut ours, end).await;
        drop(fwd);

        assert_eq!(end, End::PartnerDisconnects);
        assert_eq!(partner.await.unwrap(), b"FF\rFQ\r");
        assert_eq!(stored.await.unwrap().0, ["BID456"]);
    }
    async fn a_body_in_two_pieces() -> Vec<String> {
        let (mut ours, mut partner) = pair(8);
        let (fwd, stored) = recording_forward();
        let remote = station::Id::parse("VK2DOT").unwrap();
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        let session = tokio::spawn(async move {
            answer(&fwd, &remote, &mut ours, &SidFlags::offered_to(None), &theirs, None).await
        });
        partner
            .send(Bytes::from_static(b"FB P VK2DOT NOAM N7LEM BID456 4 0\rF> 21\r"))
            .await
            .unwrap();
        let mut got = Vec::new();
        while !got.ends_with(b"FS +\r") {
            match partner.recv().await {
                Ok(Received::Data(d)) => got.extend_from_slice(&d),
                other => panic!("unexpected {other:?}"),
            }
        }
        let body = transfer::encode(
            "Fifth try",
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
        stored.await.unwrap().0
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
        store: impl Fn() -> Result<message::Id, Rejection> + Send + 'static,
    ) -> (Vec<u8>, bool, Result<End, String>) {
        let (mut ours, mut partner) = pair(8);
        let (fwd, _stored) = storing(store);
        let remote = station::Id::parse("VK2DOT").unwrap();
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        let session = tokio::spawn(async move {
            answer(&fwd, &remote, &mut ours, &SidFlags::offered_to(None), &theirs, None)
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
                Ok(Received::Data(d)) => got.extend_from_slice(&d),
                other => panic!("unexpected {other:?}"),
            }
        }
        let body = transfer::encode(
            "Fifth try",
            &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(),
            0,
        )
        .unwrap();
        partner.send(Bytes::from(body)).await.unwrap();
        let closed = loop {
            match tokio::time::timeout(Duration::from_secs(60), partner.recv()).await {
                Ok(Ok(Received::Data(d))) => got.extend_from_slice(&d),
                Ok(Ok(Received::Closed(_))) => break true,
                Err(_) => break false,
                Ok(other) => panic!("unexpected {other:?}"),
            }
        };
        drop(partner);
        (got, closed, session.await.unwrap())
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_the_store_fails_to_keep_ends_the_session_without_a_receipt() {
        let (heard, closed, end) = after_one_body(|| Err(Rejection::Store(StoreError::Gone))).await;

        assert_eq!(heard, b"FS +\r");
        assert!(closed);
        assert_eq!(end, Err("forward: the store's thread is gone".to_owned()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_the_store_already_holds_is_acknowledged_with_our_turn() {
        let (heard, closed, end) =
            after_one_body(|| Err(Rejection::DuplicateBid(message::Bid::new("BID456").unwrap())))
                .await;

        assert_eq!(heard, b"FS +\rFF\r");
        assert!(!closed);
        assert_eq!(end, Ok(End::Disconnect));
    }

    #[tokio::test(start_paused = true)]
    async fn after_saying_fq_the_session_waits_for_the_partner_to_hang_up() {
        let (mut ours, partner) = pair(4);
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
        let (mut ours, mut partner) = pair(4);
        let t0 = tokio::time::Instant::now();

        hang_up(&mut ours, End::PartnerDisconnects).await;

        assert_eq!(t0.elapsed(), Duration::from_secs(30));
        assert_eq!(partner.recv().await, Ok(Received::Closed(Close::normal())));
    }

    #[tokio::test(start_paused = true)]
    async fn on_the_partners_fq_the_session_hangs_up_at_once() {
        let (mut ours, mut partner) = pair(4);
        let t0 = tokio::time::Instant::now();

        hang_up(&mut ours, End::Disconnect).await;

        assert_eq!(t0.elapsed(), Duration::ZERO);
        assert_eq!(partner.recv().await, Ok(Received::Closed(Close::normal())));
    }

    fn queued(msg_id: u32, to: &str, at_bbs: &str, size: usize) -> TxEntry {
        TxEntry {
            proposal: crate::mail::fbb::proposal::Message {
                format: crate::mail::fbb::proposal::Kind::Binary,
                msg_type: message::Type::Personal,
                from: "N7LEM".into(),
                to: to.into(),
                at_bbs: urf::types::message::At::new(at_bbs),
                bid: urf::types::message::Bid::new(&format!("{msg_id}_N7LEM")).unwrap(),
                size,
            },
            msg_id: message::Id(msg_id),
            body: Vec::new(),
            created: jiff::Timestamp::UNIX_EPOCH,
            subject: String::new(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_the_partner_refuses_leaves_its_queue_and_is_not_counted_as_delivered() {
        let (mut ours, mut partner) = pair(8);
        let (fwd, recorded) = recording_forward();
        let remote = station::Id::parse("VK2DOT").unwrap();
        let partner = tokio::spawn(async move {
            partner.send(Bytes::from_static(b"[FBB-7.0.10-FHB$]\r")).await.unwrap();
            let mut got = Vec::new();
            while !got.windows(2).any(|w| w == b"F>") || !got.ends_with(b"\r") {
                match partner.recv().await {
                    Ok(Received::Data(d)) => got.extend_from_slice(&d),
                    other => panic!("unexpected {other:?}"),
                }
            }
            partner.send(Bytes::from_static(b"FS -\rFF\r")).await.unwrap();
            let mut after = Vec::new();
            while !after.ends_with(b"FQ\r") {
                match partner.recv().await {
                    Ok(Received::Data(d)) => after.extend_from_slice(&d),
                    other => panic!("unexpected {other:?}"),
                }
            }
            after
        });
        let phase = LinePhase::AwaitingSid(AwaitingSid::new_outgoing(
            &ForwardRemoteConfig::new(remote),
            vec![queued(42, "N7LEM", "GB7XYZ", 100)],
        ));
        let mut ledger = Ledger::open(&[queued(42, "N7LEM", "GB7XYZ", 100)]);

        let end = run_phases(&fwd, phase, &remote, &mut ours, &mut ledger, None).await.unwrap();
        drop(fwd);

        assert_eq!(end, End::PartnerDisconnects);
        assert_eq!(partner.await.unwrap(), b"FQ\r");
        assert_eq!(recorded.await.unwrap(), (Vec::<String>::new(), vec![message::Id(42)]));
        assert_eq!(ledger.delivered, 0);
    }

    #[test]
    fn the_ledger_names_each_destination_once_and_counts_what_the_partner_took() {
        let queue = [
            queued(1, "W1AW", "gb7xyz", 100),
            queued(2, "K1ABC", "GB7XYZ", 250),
            queued(3, "VK2DOT", "", 40),
        ];
        let mut ledger = Ledger::open(&queue);
        assert_eq!(
            ledger.destinations,
            [message::At::new("GB7XYZ").unwrap(), message::At::new("VK2DOT").unwrap()]
        );
        ledger.taken(message::Id(2));
        ledger.taken(message::Id(3));
        ledger.taken(message::Id(9));
        assert_eq!(ledger.delivered, 290);
    }

    async fn scripted(
        script: &[&str],
        heard: Vec<Result<Received, urf::circuit::Error>>,
    ) -> Result<ScriptFlags, Error> {
        heard_then(script, heard, true).await
    }

    async fn heard_then(
        script: &[&str],
        heard: Vec<Result<Received, urf::circuit::Error>>,
        hang_up: bool,
    ) -> Result<ScriptFlags, Error> {
        let (near, _far) = pair(16);
        let (sender, _) = near.split();
        let (tx, rx) = mpsc::channel(heard.len().max(1));
        for received in heard {
            tx.send(received).await.unwrap();
        }
        let _held = (!hang_up).then_some(tx);
        let mut l4 = Circuit::new(sender, Box::new(urf::test_util::Scripted(rx)));
        let lines: Vec<String> = script.iter().map(|line| (*line).to_owned()).collect();
        let remote = station::Id::parse("W1AW").unwrap();
        let connector = crate::test_helpers::Double::default();
        run_script_phase(&remote, &lines, &mut l4, &connector, Timestamp::UNIX_EPOCH).await
    }

    fn reset() -> Reset {
        Reset { reason: urf::circuit::ResetReason::Remote, detail: "SABM".to_owned() }
    }

    fn loss() -> Loss {
        Loss { reason: urf::circuit::LossReason::Reassembly, detail: "gap".to_owned() }
    }

    #[tokio::test]
    async fn a_script_finishes_on_a_connected_line_split_across_frames() {
        let heard = vec![
            Ok(Received::Terminal(urf::circuit::Terminal::Binary(false))),
            Ok(Received::Data(bytes::Bytes::from_static(b"*** CONNECTED"))),
            Ok(Received::Data(bytes::Bytes::from_static(b" to W1AW\r"))),
        ];
        assert_eq!(scripted(&["C RELAY", "C W1AW"], heard).await.unwrap(), ScriptFlags::default());
    }

    #[tokio::test]
    async fn a_script_awaiting_a_line_ends_on_a_reset_a_loss_or_a_close() {
        let ended = scripted(&["C RELAY", "C W1AW"], vec![Ok(Received::Reset(reset()))]).await;
        assert!(matches!(&ended, Err(Error::ScriptReset(r)) if *r == reset()), "{ended:?}");
        let ended = scripted(&["C RELAY", "C W1AW"], vec![Ok(Received::Lost(loss()))]).await;
        assert!(matches!(&ended, Err(Error::ScriptLost(l)) if *l == loss()), "{ended:?}");
        let ended = scripted(&["C RELAY", "C W1AW"], vec![]).await;
        assert!(matches!(ended, Err(Error::ScriptDisconnected)), "{ended:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_script_pausing_ends_on_a_reset_a_loss_or_a_close() {
        let ended =
            scripted(&["PAUSE 5", "C RELAY", "C W1AW"], vec![Ok(Received::Reset(reset()))]).await;
        assert!(matches!(&ended, Err(Error::ScriptReset(r)) if *r == reset()), "{ended:?}");
        let ended =
            scripted(&["PAUSE 5", "C RELAY", "C W1AW"], vec![Ok(Received::Lost(loss()))]).await;
        assert!(matches!(&ended, Err(Error::ScriptLost(l)) if *l == loss()), "{ended:?}");
        let ended = scripted(&["PAUSE 5", "C RELAY", "C W1AW"], vec![]).await;
        assert!(matches!(ended, Err(Error::ScriptDisconnected)), "{ended:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_heard_during_a_pause_is_read_as_the_lines_after_it() {
        let heard = vec![Ok(Received::Data(bytes::Bytes::from_static(b"*** CONNECTED to W1AW\r")))];
        assert_eq!(
            heard_then(&["PAUSE 5", "C RELAY", "C W1AW"], heard, false).await.unwrap(),
            ScriptFlags::default()
        );
    }

    async fn phased(
        heard: Vec<Result<Received, urf::circuit::Error>>,
        hang_up: bool,
        idle: Option<Duration>,
    ) -> (End, Vec<u8>) {
        let (near, mut far) = pair(16);
        let (sender, _) = near.split();
        let (tx, rx) = mpsc::channel(heard.len().max(1));
        for received in heard {
            tx.send(received).await.unwrap();
        }
        let _held = (!hang_up).then_some(tx);
        let mut ours = Circuit::new(sender, Box::new(urf::test_util::Scripted(rx)));
        let (fwd, _stored) = recording_forward();
        let remote = station::Id::parse("VK2DOT").unwrap();
        let phase = LinePhase::AwaitingSid(AwaitingSid::new_outgoing(
            &ForwardRemoteConfig::new(remote),
            vec![],
        ));
        let mut ledger = Ledger::open(&[]);
        let end = run_phases(&fwd, phase, &remote, &mut ours, &mut ledger, idle).await.unwrap();
        drop(ours);
        let mut sent = Vec::new();
        while let Ok(Received::Data(data)) = far.recv().await {
            sent.extend_from_slice(&data);
        }
        (end, sent)
    }

    #[tokio::test]
    async fn a_forward_ends_on_a_reset_a_loss_or_a_close_and_passes_a_terminal_setting_over() {
        let sid = || Ok(Received::Data(Bytes::from_static(b"[FBB-7.0.10-FHB$]\r")));
        let terminal = || Ok(Received::Terminal(urf::circuit::Terminal::Binary(false)));
        let ended = [
            Ok(Received::Reset(reset())),
            Ok(Received::Lost(loss())),
            Ok(Received::Closed(Close::normal())),
            Err(urf::circuit::Error::Disconnected),
        ];
        for end in ended {
            let (end, sent) = phased(vec![terminal(), sid(), end, sid()], false, None).await;
            assert_eq!(end, End::Disconnect);
            assert_eq!(String::from_utf8(sent).unwrap(), "FF\r");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_forward_that_hears_nothing_for_its_idle_time_hangs_up() {
        let (end, _) = phased(vec![], false, Some(Duration::from_secs(300))).await;
        assert_eq!(end, End::Disconnect);
    }
}
