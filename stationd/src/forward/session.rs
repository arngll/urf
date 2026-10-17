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

use urf::circuit::Circuit;
use urf::circuit::Loss;
use urf::circuit::Received;
use urf::circuit::Reset;
use urf::config::ForwardRemoteConfig;
use urf::config::Forwarding;
use urf::mail::fbb::take_line;
use urf::mail::forward::Handle as ForwardHandle;
use urf::mail::forward::session::Ledger;
use urf::mail::forward::session::call;
use urf::mail::session::TxEntry;
use urf::transport::Endpoint;
use urf::types::station;

use crate::mail::script::Script;
use crate::mail::script::ScriptFlags;
use crate::mail::script::executor::Running;
use crate::mail::script::parse_script;

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Transport(#[from] urf::circuit::Error),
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

const BBS_IDLE_TIME: Duration = Duration::from_secs(900);

/// Run an outgoing forward session to a remote.
///
/// Connects to `endpoint` through packetd, optionally runs
/// a connect script for multi-hop routing, then exchanges FBB protocol
/// and disconnects.  Store mutations go through the `ForwardHandle`.
pub(crate) async fn run_forward_session(
    packet: Arc<urf::packetd::Protocol>,
    fwd: ForwardHandle,
    remote: station::Id,
    endpoint: Endpoint,
    partner: Arc<ForwardRemoteConfig>,
    tx_queue: Vec<TxEntry>,
    now: Timestamp,
) {
    let dst = endpoint.to_string();
    let ledger = Ledger::open(&tx_queue);
    log::info!(
        "Forward[{}]: connecting to {} ({} messages queued, script={} lines)",
        remote,
        dst,
        tx_queue.len(),
        partner.connect_script.len(),
    );

    // Open the connection through packetd.
    let mut circuit = match packet.connect(endpoint).await {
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
        let script = run_script_phase(&remote, &partner.connect_script, l4, packet.as_ref(), now);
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

    let ended = call(&fwd, &remote, l4, &partner, tx_queue, ledger, idle).await;
    if let Err(e) = ended {
        log::warn!("Forward[{remote}]: session error: {e}");
    }
    log::info!("Forward[{remote}]: session with {dst} complete");
}

/// Run the connect script phase, sending what the script says and
/// answering what it waits for.
///
/// Returns the accumulated `ScriptFlags` on success, or an `Error` on failure.
async fn run_script_phase(
    remote: &station::Id,
    script_lines: &[String],
    l4: &mut Circuit,
    packet: &urf::packetd::Protocol,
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
                let busy = port_busy(packet, port).await;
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

async fn send_all(l4: &mut Circuit, sends: Vec<Vec<u8>>) -> Result<(), Error> {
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

async fn port_busy(packet: &urf::packetd::Protocol, port: urf::types::port::Num) -> bool {
    let ports = packet.ports();
    match packet.status().await {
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    use urf::circuit::pair;

    #[tokio::test(start_paused = true)]
    async fn an_outgoing_session_hangs_up_on_a_partner_silent_for_fifteen_minutes() {
        let (calls_tx, mut calls) = mpsc::channel(1);
        let packet = Arc::new(urf::test_util::Double::answering(calls_tx).protocol());
        let (tx, mut rx) = mpsc::channel(4);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let fwd = ForwardHandle::new(tx);
        let remote = station::Id::parse("VK2DOT").unwrap();
        let endpoint = Endpoint::Netrom { dst: remote, user: remote };
        let started = Instant::now();
        let session = tokio::spawn(run_forward_session(
            packet,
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
    async fn a_hang_up_during_a_pause_ends_the_script_at_once() {
        let (mut ours, partner) = pair(4);
        let script = ["C RELAY".to_owned(), "PAUSE 30".to_owned(), "C W1AW".to_owned()];
        let began = Instant::now();
        let remote = station::Id::parse("W1AW").unwrap();
        let none = urf::packetd::Protocol::none();
        let phase =
            run_script_phase(&remote, &script, &mut ours, &none, Timestamp::constant(12 * 3600, 0));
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
            &urf::packetd::Protocol::none(),
            Timestamp::constant(12 * 3600, 0),
        )
        .await
        .unwrap();
        assert_eq!(flags, ScriptFlags::default());
        let Ok(Received::Data(sent)) = partner.recv().await else { panic!("no line") };
        assert_eq!(sent, Bytes::from_static(b"C W1AW\r"));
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
        let packet = urf::test_util::Double::default().protocol();
        run_script_phase(&remote, &lines, &mut l4, &packet, Timestamp::UNIX_EPOCH).await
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
}
