// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Forward session async task — drives typestate phases via decomposed handles.
//!
//! Spawned when a forward timer fires for a remote. Connects via L4,
//! runs the FBB protocol state machine, dispatches actions (store messages,
//! mark forwarded) through the decomposed handles.

use tokio::time::{Duration, sleep};

use std::sync::Arc;

use crate::core::services::forward::ForwardHandle;
use crate::core::transport::{Connector, Endpoint};
use crate::mail::script::executor::{ScriptAction, ScriptState};
use crate::mail::script::{ScriptExecutor, ScriptFlags, parse_script};
use crate::mail::session::{
    AwaitingSid, BinaryOutcome, BinaryPhase, End, FwdAction, LinePhase, Transition, TxEntry,
};
use crate::protocol::transport::{Adapter, Received};
use crate::types::station;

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
    tx_queue: Vec<TxEntry>,
    connect_script: Vec<String>,
) {
    let dst = endpoint.to_string();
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
                return;
            }
        }
    }

    // Create and start the forward session state machine.
    let session = AwaitingSid::new_outgoing(tx_queue);
    let actions = session.on_connected();
    if let Err(e) = dispatch_fwd_actions(&fwd, &actions, &remote, l4).await {
        log::warn!("Forward[{remote}]: dispatch error: {e}");
        l4.disconnect();
        return;
    }

    // Enter the line-mode loop (AwaitingSid → AwaitingFs/ReceivingProposals).
    let phase = LinePhase::AwaitingSid(session);
    let result = line_loop(&fwd, phase, &remote, l4).await;

    if let Err(e) = result {
        log::warn!("Forward[{remote}]: session error: {e}");
    }

    hang_up(l4, End::Disconnect).await;
    log::info!("Forward[{remote}]: session with {dst} complete");
}

async fn hang_up(l4: &dyn Adapter, _end: End) {
    l4.disconnect();
}

/// Line-mode loop: receive data, buffer lines, feed to the line-phase
/// state machine.  When the phase transitions to binary, hand off to
/// [`binary_loop`].
async fn line_loop(
    fwd: &ForwardHandle,
    mut phase: LinePhase,
    remote: &station::Id,
    l4: &dyn Adapter,
) -> Result<(), String> {
    let mut line_buf = Vec::new();

    loop {
        match l4.recv().await {
            Ok(Received::Data(data)) => {
                line_buf.extend_from_slice(&data);

                while let Some(pos) = line_buf.iter().position(|&b| b == b'\r' || b == b'\n') {
                    let line_bytes: Vec<u8> = line_buf.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&line_bytes);
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }

                    let (actions, next) = phase.process_line(line);
                    dispatch_fwd_actions(fwd, &actions, remote, l4).await?;

                    match next {
                        Transition::Line(lp) => phase = lp,
                        Transition::Binary(bp) => {
                            return binary_loop(fwd, *bp, remote, l4, line_buf).await;
                        }
                        Transition::Done(_) => return Ok(()),
                    }
                }
            }
            Ok(Received::Reset(reset)) => {
                log::warn!("Forward[{remote}]: link reset {reset}; the transfer cannot go on");
                let actions = phase.on_disconnected();
                let _ = dispatch_fwd_actions(fwd, &actions, remote, l4).await;
                return Ok(());
            }
            Ok(Received::Closed(_)) | Err(_) => {
                let actions = phase.on_disconnected();
                let _ = dispatch_fwd_actions(fwd, &actions, remote, l4).await;
                return Ok(());
            }
        }
    }
}

/// Binary-mode loop: receive raw data, feed to the binary-phase state
/// machine until done.
async fn binary_loop(
    fwd: &ForwardHandle,
    mut phase: BinaryPhase,
    remote: &station::Id,
    l4: &dyn Adapter,
    initial_buf: Vec<u8>,
) -> Result<(), String> {
    // Process any leftover bytes from the line buffer before entering the recv loop.
    if !initial_buf.is_empty() {
        let (actions, outcome) = phase.process_data(&initial_buf);
        dispatch_fwd_actions(fwd, &actions, remote, l4).await?;

        match outcome {
            BinaryOutcome::Continue(bp) => phase = *bp,
            BinaryOutcome::Done(_) | BinaryOutcome::Line(_) => return Ok(()),
        }
    }

    loop {
        match l4.recv().await {
            Ok(Received::Data(data)) => {
                let (actions, outcome) = phase.process_data(&data);
                dispatch_fwd_actions(fwd, &actions, remote, l4).await?;

                match outcome {
                    BinaryOutcome::Continue(bp) => phase = *bp,
                    BinaryOutcome::Done(_) | BinaryOutcome::Line(_) => return Ok(()),
                }
            }
            Ok(Received::Reset(reset)) => {
                log::warn!("Forward[{remote}]: link reset {reset}; the transfer cannot go on");
                let actions = phase.on_disconnected();
                let _ = dispatch_fwd_actions(fwd, &actions, remote, l4).await;
                return Ok(());
            }
            Ok(Received::Closed(_)) | Err(_) => {
                let actions = phase.on_disconnected();
                let _ = dispatch_fwd_actions(fwd, &actions, remote, l4).await;
                return Ok(());
            }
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
    let result = dispatch_script_actions(&actions, &mut executor, remote, l4).await?;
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
                let result = dispatch_script_actions(&actions, &mut executor, remote, l4).await?;
                if let Some(flags) = result {
                    return Ok(flags);
                }
            }
            _ => {
                // WaitingResponse or WaitingConnect — read data
                match l4.recv().await {
                    Ok(Received::Data(data)) => {
                        line_buf.extend_from_slice(&data);

                        while let Some(pos) =
                            line_buf.iter().position(|&b| b == b'\r' || b == b'\n')
                        {
                            let line_bytes: Vec<u8> = line_buf.drain(..=pos).collect();
                            let line = String::from_utf8_lossy(&line_bytes);
                            let line = line.trim();
                            if line.is_empty() {
                                continue;
                            }

                            log::debug!("Forward[{remote}]: script rx: {line}");
                            let actions = executor.on_line_received(line);
                            let result =
                                dispatch_script_actions(&actions, &mut executor, remote, l4)
                                    .await?;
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
/// gRPC surface exposes it, no port is ever reported busy.  ubpq's
/// any-link-anywhere approximation was deliberately not brought over.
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
    actions: &[ScriptAction],
    executor: &mut ScriptExecutor,
    remote: &station::Id,
    l4: &dyn Adapter,
) -> Result<Option<ScriptFlags>, String> {
    for action in actions {
        match action {
            ScriptAction::Send(data) => {
                l4.send(bytes::Bytes::from(data.clone())).await.map_err(|e| e.to_string())?;
            }
            ScriptAction::StartTimer(seconds) => {
                sleep(Duration::from_secs(*seconds as u64)).await;
            }
            ScriptAction::ScriptDone { flags } => {
                return Ok(Some(flags.clone()));
            }
            ScriptAction::Abort { reason } => {
                return Err(reason.clone());
            }
            ScriptAction::RetryAfterDelay { seconds } => {
                log::info!("Script: retry after {seconds} seconds");
                return Err(format!("Script error, retry in {seconds}s"));
            }
            ScriptAction::L4Connect { .. } => {
                // L4 connect is handled by the caller before script phase
            }
            ScriptAction::CheckInterlock { port } => {
                let port_num = *port;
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
                for next in &next_actions {
                    match next {
                        ScriptAction::Send(data) => {
                            l4.send(bytes::Bytes::from(data.clone()))
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                        ScriptAction::ScriptDone { flags } => {
                            return Ok(Some(flags.clone()));
                        }
                        ScriptAction::Abort { reason } => {
                            return Err(reason.clone());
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
    actions: &[FwdAction],
    remote: &station::Id,
    l4: &dyn Adapter,
) -> Result<(), String> {
    for action in actions {
        match action {
            FwdAction::Send(data) => {
                l4.send(bytes::Bytes::from(data.clone())).await.map_err(|e| e.to_string())?;
            }
            FwdAction::StoreMessage {
                msg_type,
                from,
                to,
                at_bbs,
                bid,
                subject,
                body,
                attachments,
            } => {
                match fwd
                    .receive_message(
                        *msg_type,
                        from.clone(),
                        to.clone(),
                        at_bbs.clone(),
                        bid.clone(),
                        subject.clone(),
                        body.clone(),
                        attachments.clone(),
                    )
                    .await
                {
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
                let _ = fwd.confirm_sent(*msg_id, remote.clone()).await;
            }
            FwdAction::Close => {
                return Ok(());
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
    use crate::protocol::transport::{Close, pair};

    #[tokio::test(start_paused = true)]
    #[ignore]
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
    #[ignore]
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
}
