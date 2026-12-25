// SPDX-License-Identifier: ISC

//! A task that forwards mail to one remote.
//!
//! stationd starts this program when messagesd asks for a call.
//! It connects to the remote through packetd, runs the FBB protocol, and
//! asks messagesd to store the messages it receives and to mark the ones
//! it sent.

use bytes::Bytes;
use jiff::Timestamp;
use tokio::time::{Duration, Instant, sleep};

use std::borrow::Cow;
use std::sync::Arc;

use messagesd_client::forward::Error as QueueError;
use messagesd_client::forward::Gone;
use messagesd_client::forward::Handle as ForwardHandle;
use messagesd_client::forward::session::Completion;
use messagesd_client::forward::session::call;
use urf::circuit::Circuit;
use urf::circuit::Received;
use urf::station;
use urf::transport::Endpoint;
use urf_config::ForwardRemoteConfig;
use urf_config::Forwarding;
use urf_forward::fbb::take_line;

use super::dial;
use super::disconnect;
use crate::script::Script;
use crate::script::ScriptFlags;
use crate::script::executor::Port;
use crate::script::executor::Running;
use crate::script::parse_script;

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Transport(#[from] urf::circuit::Error),
    #[error("script: {0}")]
    Script(String),
    #[error("{0} during the script")]
    Gone(#[from] Gone),
}

const BBS_IDLE_TIME: Duration = Duration::from_secs(900);

#[derive(Debug)]
struct Completed {
    flags: ScriptFlags,
    unread: Vec<u8>,
}

/// Run an outgoing forward session to a remote.
///
/// Connects to `endpoint` through packetd, runs the partner's connect
/// script if it has one, exchanges mail with the FBB protocol, and
/// disconnects.  Changes to the store go through the `ForwardHandle`.
pub(crate) async fn run_forward_session(
    packet: Arc<urf::packetd::Protocol>,
    fwd: ForwardHandle,
    endpoint: Endpoint,
    partner: Arc<ForwardRemoteConfig>,
    now: Timestamp,
) -> Result<(), QueueError> {
    let remote = partner.id;
    let dst = endpoint.to_string();
    let Some((mut circuit, mut tx_queue, ledger)) = dial(&packet, &fwd, &remote, endpoint).await?
    else {
        return Ok(());
    };
    let l4 = &mut circuit;

    let mut partner = Cow::Borrowed(&*partner);
    let mut idle = Some(BBS_IDLE_TIME);
    let mut heard = Vec::new();
    if !partner.connect_script.is_empty() {
        let script = run_script_phase(&remote, &partner.connect_script, l4, packet.as_ref(), now);
        let outcome = match tokio::time::timeout(partner.con_timeout, script).await {
            Ok(outcome) => outcome,
            Err(_) => Err(Gone::Silent(partner.con_timeout).into()),
        };
        match outcome {
            Ok(Completed { flags, unread }) => {
                log::info!("Forward[{remote}]: script completed, flags={flags:?}");
                if flags.text_forwarding {
                    partner.to_mut().forwarding = Forwarding::Mbl { ctrl_z: false };
                }
                idle = flags.idle_time.or(idle);
                heard = unread;
                if let Some(ref filter) = flags.msg_filter {
                    tx_queue.retain(|entry| filter.allows(entry.proposal.header.msg_type));
                }
            }
            Err(e) => {
                log::warn!("Forward[{remote}]: script failed: {e}");
                disconnect(circuit, ledger, &fwd, &remote, Completion::Incomplete).await;
                return Ok(());
            }
        }
    }

    if let Err(e) = fwd.reached(&remote).await {
        log::warn!("Forward[{remote}]: telling messagesd the partner was reached: {e}");
    }

    let ended = call(&fwd, l4, &partner, tx_queue, ledger, heard, idle).await;
    match ended {
        Ok(_) => log::info!("Forward[{remote}]: session with {dst} complete"),
        Err(e) => log::warn!("Forward[{remote}]: session with {dst} failed: {e}"),
    }
    circuit.hang_up().await;
    Ok(())
}

/// Run the connect script, sending its lines and waiting for the
/// responses it expects.
///
/// Returns the `ScriptFlags` that the script set and what was received
/// after its last line, or an `Error` if it failed.
async fn run_script_phase(
    remote: &station::Id,
    script_lines: &[String],
    l4: &mut Circuit,
    packet: &urf::packetd::Protocol,
    started_at: Timestamp,
) -> Result<Completed, Error> {
    let started = Instant::now();
    let now = || started_at + started.elapsed();
    let mut line_buf = Vec::new();
    let (sends, mut running) = Script::new(parse_script(script_lines)).start(now());
    send_all(l4, sends).await?;
    loop {
        running = match running {
            Running::Done(flags) => return Ok(Completed { flags, unread: line_buf }),
            Running::Greeted { flags, sid } => {
                let unread = [sid.as_bytes(), b"\r", &line_buf].concat();
                return Ok(Completed { flags, unread });
            }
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
                let found = if busy { Port::Busy } else { Port::Free };
                let (sends, next) = then.found(found);
                send_all(l4, sends).await?;
                next
            }
            Running::AwaitingLine(waiting) => {
                let Some(line) = take_line(&mut line_buf) else {
                    script_heard(l4.recv().await, &mut line_buf)?;
                    running = Running::AwaitingLine(waiting);
                    continue;
                };
                log::debug!("Forward[{remote}]: script rx: {line}");
                let (sends, next) = waiting.line(&line);
                send_all(l4, sends).await?;
                next
            }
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
    if let Some(data) = Gone::heard(received)? {
        line_buf.extend_from_slice(&data);
    }
    Ok(())
}

async fn port_busy(packet: &urf::packetd::Protocol, port: urf::port::Num) -> bool {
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
            log::warn!("interlock on port {port}: packetd did not answer: {e}");
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    use urf::circuit::pair;
    use urf::circuit::{Loss, Reset};
    use urf::transport::Called;

    #[tokio::test(start_paused = true)]
    async fn an_outgoing_session_hangs_up_on_a_partner_silent_for_fifteen_minutes() {
        let (calls_tx, mut calls) = mpsc::channel(1);
        let packet = Arc::new(urf::packetd::testing::Double::answering(calls_tx).protocol());
        let (fwd, _recorded) = messagesd_client::test_util::recording_forward(None, |_| {
            panic!("the partner sends nothing")
        });
        let remote = station::Id::parse("VK2DOT").unwrap();
        let endpoint = Endpoint { called: Called::Netrom { dst: remote }, src: remote };
        let started = Instant::now();
        let session = tokio::spawn(run_forward_session(
            packet,
            fwd,
            endpoint,
            Arc::new(ForwardRemoteConfig::new(remote)),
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
        tokio::time::timeout(Duration::from_secs(60), session).await.unwrap().unwrap().unwrap();
        assert_eq!(ended, Some(Duration::from_secs(900)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_sid_in_the_same_data_as_the_scripts_last_line_is_answered() {
        assert_the_sid_is_answered(
            "C W1AW",
            b"*** CONNECTED to W1AW\r[FBB-7.0.10-FHB$]\rW1AW BBS>\r",
        )
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_sid_that_answers_the_scripts_last_line_is_answered() {
        assert_the_sid_is_answered("BBS", b"[FBB-7.0.10-FHB$]\rW1AW BBS>\r").await;
    }

    async fn assert_the_sid_is_answered(last_line: &str, said: &'static [u8]) {
        let (calls_tx, mut calls) = mpsc::channel(1);
        let packet = Arc::new(urf::packetd::testing::Double::answering(calls_tx).protocol());
        let (fwd, _recorded) = messagesd_client::test_util::recording_forward(None, |_| {
            panic!("the partner has no messages")
        });
        let remote = station::Id::parse("W1AW").unwrap();
        let mut config = ForwardRemoteConfig::new(remote);
        config.connect_script = vec!["C RELAY".to_owned(), last_line.to_owned()];
        let endpoint = Endpoint { called: Called::Netrom { dst: remote }, src: remote };
        let session = tokio::spawn(run_forward_session(
            packet,
            fwd,
            endpoint,
            Arc::new(config),
            Timestamp::UNIX_EPOCH,
        ));
        let (_, mut partner) = calls.recv().await.unwrap();
        assert_eq!(partner.recv().await, Ok(Received::Data(format!("{last_line}\r").into())));
        partner.send(Bytes::from_static(said)).await.unwrap();

        let mut heard = Vec::new();
        while !heard.ends_with(b"FF\r") {
            match partner.recv().await {
                Ok(Received::Data(data)) => heard.extend_from_slice(&data),
                other => panic!("unexpected {other:?} after {heard:?}"),
            }
        }
        assert_eq!(
            String::from_utf8(heard).unwrap(),
            format!("[ubb-{}-FHBD$]\rFF\r", env!("CARGO_PKG_VERSION"))
        );
        partner.send(Bytes::from_static(b"FQ\r")).await.unwrap();
        session.await.unwrap().unwrap();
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
        assert!(matches!(phase.await, Err(Error::Gone(Gone::HungUp))));
        assert_eq!(began.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn a_pause_keeps_what_the_link_says_for_the_next_wait() {
        let (mut ours, mut partner) = pair(4);
        let script = ["C RELAY".to_owned(), "PAUSE 30".to_owned(), "C W1AW".to_owned()];
        partner.send(Bytes::from_static(b"*** CONNECTED to W1AW\r")).await.unwrap();
        let completed = run_script_phase(
            &station::Id::parse("W1AW").unwrap(),
            &script,
            &mut ours,
            &urf::packetd::Protocol::none(),
            Timestamp::constant(12 * 3600, 0),
        )
        .await
        .unwrap();
        assert_eq!(completed.flags, ScriptFlags::default());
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
        let mut l4 = Circuit::new(sender, Box::new(urf::circuit::testing::Scripted(rx)));
        let lines: Vec<String> = script.iter().map(|line| (*line).to_owned()).collect();
        let remote = station::Id::parse("W1AW").unwrap();
        let packet = urf::packetd::testing::Double::default().protocol();
        run_script_phase(&remote, &lines, &mut l4, &packet, Timestamp::UNIX_EPOCH)
            .await
            .map(|completed| completed.flags)
    }

    fn reset() -> Reset {
        Reset { reason: urf::circuit::ResetReason::Remote, detail: "SABM".to_owned() }
    }

    fn loss() -> Loss {
        Loss::Reassembly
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
        assert!(matches!(&ended, Err(Error::Gone(Gone::Reset(r))) if *r == reset()), "{ended:?}");
        let ended = scripted(&["C RELAY", "C W1AW"], vec![Ok(Received::Lost(loss()))]).await;
        assert!(matches!(&ended, Err(Error::Gone(Gone::Lost(l))) if *l == loss()), "{ended:?}");
        let ended = scripted(&["C RELAY", "C W1AW"], vec![]).await;
        assert!(matches!(ended, Err(Error::Gone(Gone::HungUp))), "{ended:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_script_pausing_ends_on_a_reset_a_loss_or_a_close() {
        let ended =
            scripted(&["PAUSE 5", "C RELAY", "C W1AW"], vec![Ok(Received::Reset(reset()))]).await;
        assert!(matches!(&ended, Err(Error::Gone(Gone::Reset(r))) if *r == reset()), "{ended:?}");
        let ended =
            scripted(&["PAUSE 5", "C RELAY", "C W1AW"], vec![Ok(Received::Lost(loss()))]).await;
        assert!(matches!(&ended, Err(Error::Gone(Gone::Lost(l))) if *l == loss()), "{ended:?}");
        let ended = scripted(&["PAUSE 5", "C RELAY", "C W1AW"], vec![]).await;
        assert!(matches!(ended, Err(Error::Gone(Gone::HungUp))), "{ended:?}");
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
