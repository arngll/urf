// SPDX-License-Identifier: MIT

//! Forward session async task — drives typestate phases via decomposed handles.
//!
//! Spawned when a forward timer fires for a remote. Connects via L4,
//! runs the FBB protocol state machine, dispatches actions (store messages,
//! mark forwarded) through the decomposed handles.

use tokio::time::{Duration, sleep};

use std::sync::Arc;

use crate::core::services::forward::ForwardHandle;
use crate::core::transport::{Connector, Endpoint};
use crate::mail::fbb::{HANGUP_WAIT, take_line};
use crate::mail::script::executor::{ScriptAction, ScriptState};
use crate::mail::script::{ScriptExecutor, ScriptFlags, parse_script};
use crate::mail::session::{
    AwaitingSid, BinaryPhase, End, FwdAction, LinePhase, Transition, TxEntry,
};
use crate::protocol::transport::{Adapter, Received};
use crate::types::config::ForwardRemoteConfig;
use crate::types::fwd_history::Outcome;
use crate::types::{message, station};

pub(crate) struct Ledger {
    started: tokio::time::Instant,
    destinations: Vec<String>,
    sizes: std::collections::HashMap<message::Id, u64>,
    delivered: u64,
}

impl Ledger {
    pub(crate) fn open(tx_queue: &[TxEntry]) -> Self {
        let mut destinations: Vec<String> = tx_queue
            .iter()
            .map(|entry| {
                let proposal = &entry.proposal;
                if proposal.at_bbs.is_empty() { &proposal.to } else { &proposal.at_bbs }
            })
            .map(|dst| dst.to_ascii_uppercase())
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

/// Run an outgoing forward session to a remote.
///
/// Connects to `endpoint` through the protocol engine, optionally runs
/// a connect script for multi-hop routing, then exchanges FBB protocol
/// and disconnects.  Store mutations go through the `ForwardHandle`.
pub async fn run_forward_session(
    connector: Arc<dyn Connector>,
    fwd: ForwardHandle,
    remote: station::Id,
    endpoint: Endpoint,
    partner: ForwardRemoteConfig,
    tx_queue: Vec<TxEntry>,
    connect_script: Vec<String>,
) {
    let dst = endpoint.to_string();
    let mut ledger = Ledger::open(&tx_queue);
    log::info!(
        "Forward[{}]: connecting to {} ({} messages queued, script={} lines)",
        remote,
        dst,
        tx_queue.len(),
        connect_script.len(),
    );

    // Open the connection through the protocol engine.
    let adapter = match connector.connect(endpoint).await {
        Ok(established) => {
            log::info!("Forward[{remote}]: connected to {dst}");
            established.adapter
        }
        Err(e) => {
            log::warn!("Forward[{remote}]: connect to {dst} failed: {e}");
            ledger.close(&fwd, &remote, false).await;
            return;
        }
    };
    let l4 = adapter.as_ref();

    // Run connect script if present
    let mut tx_queue = tx_queue;
    if !connect_script.is_empty() {
        match run_script_phase(&remote, &connect_script, l4).await {
            Ok(flags) => {
                log::info!("Forward[{remote}]: script completed, flags={flags:?}");
                // Apply msg_filter to TX queue
                if let Some(ref filter) = flags.msg_filter {
                    tx_queue.retain(|entry| {
                        use crate::types::message;
                        match entry.proposal.msg_type {
                            message::Type::Bulletin => filter.send_b,
                            message::Type::Personal => filter.send_p,
                            message::Type::Traffic => filter.send_t,
                        }
                    });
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
    let (end, complete) = match run_phases(&fwd, phase, &remote, l4, &mut ledger).await {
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

async fn hang_up(l4: &dyn Adapter, end: End) {
    if end == End::PartnerDisconnects {
        let gone = async { while let Ok(Received::Data(_)) = l4.recv().await {} };
        let _ = tokio::time::timeout(HANGUP_WAIT, gone).await;
    }
    l4.disconnect();
}

enum Phase {
    Line(LinePhase),
    Binary(BinaryPhase),
}

async fn run_phases(
    fwd: &ForwardHandle,
    phase: LinePhase,
    remote: &station::Id,
    l4: &dyn Adapter,
    ledger: &mut Ledger,
) -> Result<End, String> {
    let mut phase = Phase::Line(phase);
    let mut buf: Vec<u8> = Vec::new();

    loop {
        match l4.recv().await {
            Ok(Received::Data(data)) => buf.extend_from_slice(&data),
            Ok(Received::Reset(reset)) => {
                log::warn!("Forward[{remote}]: link reset {reset}; the transfer cannot go on");
                return Ok(End::Disconnect);
            }
            Ok(Received::Closed(_)) | Err(_) => return Ok(End::Disconnect),
        }

        loop {
            let (mut actions, mut next) = match phase {
                Phase::Line(lp) => match take_line(&mut buf) {
                    Some(line) => lp.process_line(&line),
                    None => {
                        phase = Phase::Line(lp);
                        break;
                    }
                },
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
                    Transition::Binary(bp) => break Phase::Binary(*bp),
                    Transition::Decide(deciding) => {
                        let dispositions = fwd
                            .dispositions(deciding.proposals().to_vec())
                            .await
                            .map_err(|e| e.to_string())?;
                        (actions, next) = deciding.decide(dispositions);
                    }
                    Transition::Done(end) => return Ok(end),
                }
            };
        }
    }
}

/// Run the connect script phase. Drives the ScriptExecutor state machine,
/// dispatching sends through the session and waiting for responses.
///
/// Returns the accumulated `ScriptFlags` on success, or an error string on failure.
async fn run_script_phase(
    remote: &station::Id,
    script_lines: &[String],
    l4: &dyn Adapter,
) -> Result<ScriptFlags, String> {
    let commands = parse_script(script_lines);
    let mut executor = ScriptExecutor::new(commands);

    // Compute current time of day for TIMES checks
    let now_secs = {
        use std::time::SystemTime;
        let since_epoch =
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
        (since_epoch % 86400) as u32
    };

    let actions = executor.start(now_secs);
    let result = dispatch_script_actions(actions, &mut executor, remote, l4).await?;
    if let Some(flags) = result {
        return Ok(flags);
    }

    // Main script loop — receive data, feed lines to executor
    let mut line_buf = Vec::new();

    loop {
        match executor.state() {
            ScriptState::Done | ScriptState::Failed | ScriptState::Skipped => {
                break;
            }
            ScriptState::Paused => {
                let actions = executor.on_timer_expired();
                let result = dispatch_script_actions(actions, &mut executor, remote, l4).await?;
                if let Some(flags) = result {
                    return Ok(flags);
                }
            }
            _ => {
                // WaitingResponse or WaitingConnect — read data
                match l4.recv().await {
                    Ok(Received::Data(data)) => {
                        line_buf.extend_from_slice(&data);

                        while let Some(line) = take_line(&mut line_buf) {
                            log::debug!("Forward[{remote}]: script rx: {line}");
                            let actions = executor.on_line_received(&line);
                            let result =
                                dispatch_script_actions(actions, &mut executor, remote, l4).await?;
                            if let Some(flags) = result {
                                return Ok(flags);
                            }
                        }
                    }
                    Ok(Received::Reset(reset)) => {
                        return Err(format!("Link reset {reset} during script"));
                    }
                    Ok(Received::Closed(_)) | Err(_) => {
                        return Err("Disconnected during script".into());
                    }
                }
            }
        }
    }

    // If we got here via Done, return default flags
    Ok(executor.flags().clone())
}

/// Whether a port is busy with active connections.
///
/// Port/link state lives in the protocol engine; until the engine's
/// gRPC surface exposes it, no port is ever reported busy.  The old
/// tree's any-link-anywhere approximation was deliberately left behind.
async fn check_port_interlock(_port_num: u16) -> bool {
    false
}

/// Dispatch script actions. Returns Ok(Some(flags)) if script is done,
/// Ok(None) to continue, Err on failure.
///
/// When a `CheckInterlock` action is encountered, queries the node for
/// active connections on the specified port and calls the appropriate
/// executor callback (`on_interlock_free` / `on_interlock_busy`).
async fn dispatch_script_actions(
    actions: Vec<ScriptAction>,
    executor: &mut ScriptExecutor,
    remote: &station::Id,
    l4: &dyn Adapter,
) -> Result<Option<ScriptFlags>, String> {
    for action in actions {
        match action {
            ScriptAction::Send(data) => {
                l4.send(bytes::Bytes::from(data)).await.map_err(|e| e.to_string())?;
            }
            ScriptAction::StartTimer(seconds) => {
                sleep(Duration::from_secs(seconds as u64)).await;
            }
            ScriptAction::ScriptDone { flags } => {
                return Ok(Some(flags));
            }
            ScriptAction::Abort { reason } => {
                return Err(reason);
            }
            ScriptAction::RetryAfterDelay { seconds } => {
                log::info!("Script: retry after {seconds} seconds");
                return Err(format!("Script error, retry in {seconds}s"));
            }
            ScriptAction::L4Connect { .. } => {
                // L4 connect is handled by the caller before script phase
            }
            ScriptAction::CheckInterlock { port } => {
                let port_num = port;
                let busy = check_port_interlock(port_num).await;

                log::debug!(
                    "Forward[{}]: interlock check on port {} — {}",
                    remote,
                    port_num,
                    if busy { "BUSY" } else { "free" },
                );

                // Drive the executor with the interlock result.
                // The follow-up actions (Send / Abort) never contain another
                // CheckInterlock, so we can dispatch them inline without recursion.
                let next_actions =
                    if busy { executor.on_interlock_busy() } else { executor.on_interlock_free() };
                for next in next_actions {
                    match next {
                        ScriptAction::Send(data) => {
                            l4.send(bytes::Bytes::from(data)).await.map_err(|e| e.to_string())?;
                        }
                        ScriptAction::ScriptDone { flags } => {
                            return Ok(Some(flags));
                        }
                        ScriptAction::Abort { reason } => {
                            return Err(reason);
                        }
                        _ => {}
                    }
                }
                return Ok(None);
            }
        }
    }
    Ok(None)
}

/// Dispatch FwdActions through decomposed handles.
async fn dispatch_fwd_actions(
    fwd: &ForwardHandle,
    actions: Vec<FwdAction>,
    remote: &station::Id,
    l4: &dyn Adapter,
    ledger: &mut Ledger,
) -> Result<(), String> {
    for action in actions {
        match action {
            FwdAction::Send(data) => {
                l4.send(bytes::Bytes::from(data)).await.map_err(|e| e.to_string())?;
            }
            FwdAction::StoreMessage(delivery) => {
                let (from, to) = (delivery.from.clone(), delivery.to.clone());
                match fwd.receive_message(delivery).await {
                    Ok(msg_id) => {
                        log::info!(
                            "Forward[{remote}]: stored message #{msg_id} from {from} to {to}",
                        );
                    }
                    Err(e) => {
                        log::warn!("Forward[{remote}]: store rejected: {e}");
                    }
                }
            }
            FwdAction::MarkForwarded { msg_id } => {
                ledger.taken(msg_id);
                let _ = fwd.confirm_sent(msg_id, remote.clone()).await;
            }
            FwdAction::Error(e) => {
                log::warn!("Forward[{remote}]: protocol error: {e}");
                return Err(e.clone());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use tokio::sync::mpsc;

    use crate::core::services::forward::ForwardCommand;
    use crate::mail::fbb::lzhuf;
    use crate::mail::fbb::proposal::Disposition;
    use crate::mail::fbb::transfer;
    use crate::protocol::transport::{Close, pair};
    use crate::types::message;

    /// A forward handle whose task accepts every proposal and records
    /// the BIDs of the messages it is given, until the handle is dropped.
    fn recording_forward() -> (ForwardHandle, tokio::task::JoinHandle<Vec<String>>) {
        let (tx, mut rx) = mpsc::channel(4);
        let stored = tokio::spawn(async move {
            let mut bids = Vec::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    ForwardCommand::Dispositions { proposals, reply } => {
                        let _ = reply.send(vec![Disposition::Accept; proposals.len()]);
                    }
                    ForwardCommand::ReceiveMessage { delivery, reply } => {
                        let _ = reply.send(Ok(message::Id(2)));
                        bids.push(delivery.bid);
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            bids
        });
        (ForwardHandle::new(tx), stored)
    }

    /// Everything the partner reads until the session is closed.
    async fn read_to_close(partner: &dyn Adapter) -> Vec<u8> {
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
    async fn the_partners_ff_in_the_same_chunk_as_the_last_body_is_heard() {
        let (ours, partner) = pair(8);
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
            let mut chunk = transfer::encode_binary_message(
                "Fifth try",
                &lzhuf::compress(b"body", lzhuf::Framing::B0),
                0,
                256,
            )
            .unwrap();
            chunk.extend_from_slice(b"FF\r");
            partner.send(Bytes::from(chunk)).await.unwrap();
            read_to_close(&partner).await
        });
        let phase = LinePhase::AwaitingSid(AwaitingSid::new_outgoing(
            &ForwardRemoteConfig::default(),
            vec![],
        ));

        let end = tokio::time::timeout(
            Duration::from_secs(60),
            run_phases(&fwd, phase, &remote, &ours, &mut Ledger::open(&[])),
        )
        .await
        .expect("the session must not wait for a line it already has")
        .unwrap();
        hang_up(&ours, end).await;
        drop(fwd);

        assert_eq!(end, End::PartnerDisconnects);
        assert_eq!(partner.await.unwrap(), b"FF\rFQ\r");
        assert_eq!(stored.await.unwrap(), ["BID456"]);
    }

    #[tokio::test(start_paused = true)]
    async fn after_saying_fq_the_session_waits_for_the_partner_to_hang_up() {
        let (ours, partner) = pair(4);
        let t0 = tokio::time::Instant::now();
        let partner = tokio::spawn(async move {
            partner.send(bytes::Bytes::from_static(b"FQ\r")).await.unwrap();
            sleep(Duration::from_secs(3)).await;
            partner.disconnect();
        });

        hang_up(&ours, End::PartnerDisconnects).await;

        assert_eq!(t0.elapsed(), Duration::from_secs(3));
        partner.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_never_hangs_up_is_given_up_on_after_thirty_seconds() {
        let (ours, partner) = pair(4);
        let t0 = tokio::time::Instant::now();

        hang_up(&ours, End::PartnerDisconnects).await;

        assert_eq!(t0.elapsed(), Duration::from_secs(30));
        assert_eq!(partner.recv().await, Ok(Received::Closed(Close::normal())));
    }

    #[tokio::test(start_paused = true)]
    async fn on_the_partners_fq_the_session_hangs_up_at_once() {
        let (ours, partner) = pair(4);
        let t0 = tokio::time::Instant::now();

        hang_up(&ours, End::Disconnect).await;

        assert_eq!(t0.elapsed(), Duration::ZERO);
        assert_eq!(partner.recv().await, Ok(Received::Closed(Close::normal())));
    }

    fn carrying(msg_id: u32, to: &str, at_bbs: &str, size: usize) -> TxEntry {
        TxEntry {
            proposal: crate::mail::fbb::proposal::Message {
                format: crate::mail::fbb::proposal::Kind::Binary,
                msg_type: message::Type::Personal,
                from: "N7LEM".into(),
                to: to.into(),
                at_bbs: at_bbs.into(),
                bid: format!("{msg_id}_N7LEM"),
                size,
            },
            msg_id: message::Id(msg_id),
            body: Vec::new(),
            created: jiff::Timestamp::UNIX_EPOCH,
            subject: String::new(),
        }
    }

    #[test]
    fn the_ledger_names_each_destination_once_and_counts_what_the_partner_took() {
        let queue = [
            carrying(1, "W1AW", "gb7xyz", 100),
            carrying(2, "K1ABC", "GB7XYZ", 250),
            carrying(3, "VK2DOT", "", 40),
        ];
        let mut ledger = Ledger::open(&queue);
        assert_eq!(ledger.destinations, ["GB7XYZ", "VK2DOT"]);
        ledger.taken(message::Id(2));
        ledger.taken(message::Id(3));
        ledger.taken(message::Id(9));
        assert_eq!(ledger.delivered, 290);
    }
}
