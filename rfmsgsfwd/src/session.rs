// SPDX-License-Identifier: ISC

//! A task that forwards mail to one remote.
//!
//! messagesd starts this program for each call.
//! It connects to the remote through packetd, runs the FBB protocol, and
//! asks messagesd to store the messages it receives and to mark the ones
//! it sent.

use bytes::Bytes;
use jiff::Timestamp;
use tokio::time::{Duration, Instant, sleep};

use std::borrow::Cow;

use messagesd_client::forward::Gone;
use messagesd_client::forward::Handle as ForwardHandle;
use messagesd_client::forward::session as forward;
use messagesd_client::forward::session::{CircuitLink, Failure, send_on};
use urf::circuit::Circuit;
use urf::circuit::Received;
use urf::station;
use urf_config::ForwardRemoteConfig;
use urf_config::Forwarding;
use urf_forward::fbb::BBS_IDLE_TIME;
use urf_forward::fbb::LineTooLong;
use urf_forward::fbb::take_line;
use urf_forward::session::End;
use urf_forward::session::TxEntry;
use urf_mail::octets;

use crate::script::Script;
use crate::script::ScriptFlags;
use crate::script::executor::Port;
use crate::script::executor::Reason;
use crate::script::executor::Running;
use crate::script::parse_script;

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("{0} during the script")]
    Line(#[from] LineTooLong),
    #[error("script: {0}")]
    Script(Reason),
    #[error("{0} during the script")]
    Gone(#[from] Gone),
    #[error(transparent)]
    Session(#[from] forward::Error),
}

impl Failure for Error {
    fn is_ours(&self) -> bool {
        match self {
            Self::Script(Reason::OutsideTimeBand | Reason::PortBusy) => true,
            Self::Script(Reason::NotConnected) => false,
            Self::Line(_) => false,
            Self::Gone(gone) => gone.is_ours(),
            Self::Session(why) => why.is_ours(),
        }
    }
}

#[derive(Debug)]
struct Completed {
    flags: ScriptFlags,
    unread: Vec<u8>,
}

/// Run an outgoing forward session to a remote.
///
/// Runs the partner's connect script if it has one, and exchanges mail
/// with the FBB protocol.  Changes to the store go through the
/// `ForwardHandle`.
pub(crate) async fn session(
    fwd: &ForwardHandle,
    partner: &ForwardRemoteConfig,
    mut tx_queue: Vec<TxEntry>,
    l4: &mut CircuitLink,
    ledger: &mut forward::Ledger,
    packet: &urf::packetd::Protocol,
    now: Timestamp,
) -> Result<End, Error> {
    let remote = &partner.id;
    let mut partner = Cow::Borrowed(partner);
    let mut heard = Vec::new();
    if !partner.connect_script.is_empty() {
        let script = run_script_phase(remote, &partner.connect_script, l4.circuit(), packet, now);
        let Completed { flags, unread } = tokio::time::timeout(partner.con_timeout, script)
            .await
            .map_err(|_| Gone::Silent(partner.con_timeout))??;
        log::info!("Forward[{remote}]: script completed, flags={flags:?}");
        if flags.text_forwarding {
            partner.to_mut().forwarding = Forwarding::Mbl { ctrl_z: false };
        }
        l4.restart_idle(flags.idle_time.unwrap_or(BBS_IDLE_TIME));
        heard = unread;
        if let Some(filter) = &flags.msg_filter {
            tx_queue.retain(|entry| filter.allows(entry.proposal.header.msg_type));
        }
    }

    if let Err(e) = fwd.reached(remote).await {
        log::warn!("Forward[{remote}]: telling messagesd the partner was reached: {e}");
    }

    Ok(forward::call(fwd, l4, &partner, tx_queue, ledger, heard).await?)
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
                let Some(line) = take_line(&mut line_buf)? else {
                    script_heard(l4.recv().await, &mut line_buf)?;
                    running = Running::AwaitingLine(waiting);
                    continue;
                };
                log::debug!("Forward[{remote}]: script rx: {:?}", line.text());
                let (sends, next) = waiting.line(&octets::lossy(line.text()));
                send_all(l4, sends).await?;
                next
            }
        };
    }
}

async fn send_all(l4: &mut Circuit, sends: Vec<Vec<u8>>) -> Result<(), Error> {
    for data in sends {
        send_on(l4, Bytes::from(data)).await?;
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

fn script_heard(received: Received, line_buf: &mut Vec<u8>) -> Result<(), Error> {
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
    use std::sync::Arc;

    use rand::SeedableRng;
    use rand::rngs::StdRng;
    use tokio::sync::{broadcast, mpsc};
    use tokio_util::sync::CancellationToken;

    use messagesd::test_util::Served;
    use messagesd_client::fwd_history::{DestinationHistory, PartnerStats};
    use urf::circuit::pair;
    use urf::circuit::{Loss, Reset};
    use urf::packet::Handle;
    use urf::packet::calls::Figures;
    use urf::packet::double::example::{netrom_established, node_identity};
    use urf::packet::double::{Double, Recorder, channel};
    use urf::transport::Endpoint;
    use urf_mail::message;
    use urf_mail::message::testing::{NOW, new_message};

    use crate::Forward;

    fn forwarding(
        partner: ForwardRemoteConfig,
        calls: mpsc::Sender<(Endpoint, Circuit)>,
    ) -> Forward {
        Forward {
            station: "N7LEM".parse::<station::Id>().unwrap(),
            partner: Arc::new(partner),
            packet: Arc::new(urf::packetd::testing::Double::answering(calls).protocol()),
            messages: messagesd::test_util::served().client.forward(),
            now: Timestamp::UNIX_EPOCH,
            rng: StdRng::seed_from_u64(0),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_outgoing_session_hangs_up_on_a_partner_silent_for_fifteen_minutes() {
        let (calls_tx, mut calls) = mpsc::channel(1);
        let remote = "VK2DOT".parse::<station::Id>().unwrap();
        let started = Instant::now();
        let session = tokio::spawn(
            forwarding(ForwardRemoteConfig::new(remote), calls_tx).run(CancellationToken::new()),
        );
        let (_, mut partner) = calls.recv().await.unwrap();
        partner.send(Bytes::from_static(b"[FBB-7.0.10-FHB$]\rN7LEM BBS> ")).await.unwrap();

        let ended = loop {
            match tokio::time::timeout(Duration::from_secs(3600), partner.recv()).await {
                Ok(Received::Data(_)) => {}
                Ok(Received::Closed(_)) => break Some(started.elapsed()),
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
        let remote = "W1AW".parse::<station::Id>().unwrap();
        let mut config = ForwardRemoteConfig::new(remote);
        config.connect_script = vec!["C RELAY".to_owned(), last_line.to_owned()];
        let session = tokio::spawn(forwarding(config, calls_tx).run(CancellationToken::new()));
        let (_, mut partner) = calls.recv().await.unwrap();
        assert_eq!(partner.recv().await, Received::Data(format!("{last_line}\r").into()));
        partner.send(Bytes::from_static(said)).await.unwrap();

        let mut heard = Vec::new();
        while !heard.ends_with(b"FF\r") {
            match partner.recv().await {
                Received::Data(data) => heard.extend_from_slice(&data),
                other => panic!("unexpected {other:?} after {heard:?}"),
            }
        }
        assert_eq!(
            String::from_utf8(heard).unwrap(),
            format!("[ubb-{}-FHB$]\rFF\r", env!("CARGO_PKG_VERSION"))
        );
        partner.send(Bytes::from_static(b"FQ\r")).await.unwrap();
        session.await.unwrap().unwrap();
    }

    async fn recorded_after(
        script: &[&str],
        hang_up: bool,
    ) -> Vec<(String, station::Id, u32, u32)> {
        let (calls_tx, mut calls) = mpsc::channel(1);
        let messagesd = messagesd::test_util::served();
        let remote = "W1AW".parse::<station::Id>().unwrap();
        let new = new_message(message::Type::Personal, "N7LEM", "VK2DOT", "Hi", NOW);
        let queued = messagesd.stores.messages.create_message(new, "body").unwrap();
        messagesd.stores.messages.enqueue_for_remotes(queued, vec![remote], NOW).unwrap();
        let mut config = ForwardRemoteConfig::new(remote);
        config.connect_script = script.iter().map(|line| (*line).to_owned()).collect();
        let mut forward = forwarding(config, calls_tx);
        forward.messages = messagesd.client.forward();
        let session = tokio::spawn(forward.run(CancellationToken::new()));
        let (_, partner) = calls.recv().await.unwrap();
        if hang_up {
            partner.disconnect();
        }
        session.await.unwrap().unwrap();
        let destinations = messagesd.client.hadr.destinations().await.unwrap();
        let told = |DestinationHistory { dst, partners, .. }| {
            let told =
                move |p: PartnerStats| (dst.to_string(), p.id, p.success_count, p.fail_count);
            partners.into_iter().map(told)
        };
        destinations.into_iter().flat_map(told).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_hangs_up_during_the_script_is_recorded_as_a_failed_session() {
        let w1aw = "W1AW".parse::<station::Id>().unwrap();
        let recorded = recorded_after(&["C RELAY", "C W1AW"], true).await;
        assert_eq!(recorded, [("VK2DOT".to_owned(), w1aw, 0, 1)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_script_that_our_own_clock_or_port_does_not_let_run_is_not_recorded() {
        for ours in ["TIMES 0100 0200", "INTERLOCK 1"] {
            assert_eq!(recorded_after(&["C W1AW", ours, "C W1AW"], false).await, [], "{ours}");
        }
    }

    struct Called {
        packetd: Recorder,
        messagesd: Served,
        session: tokio::task::JoinHandle<Result<(), crate::Error>>,
    }

    impl Called {
        async fn with_mail(figures: Figures) -> Self {
            let (double, packetd) = Double::recording();
            packetd.identity_as(node_identity());
            packetd.netrom_circuits_as(Some(netrom_established()));
            packetd.figures_as(Some(figures));
            let client = Handle::register(channel(double)).await.unwrap();
            let packet = urf::packetd::Protocol::over(client, broadcast::channel(4).0).await;
            let messagesd = messagesd::test_util::served();
            let remote = "W1AW".parse::<station::Id>().unwrap();
            let new = new_message(message::Type::Personal, "N7LEM", "VK2DOT", "Hi", NOW);
            let queued = messagesd.stores.messages.create_message(new, "body").unwrap();
            messagesd.stores.messages.enqueue_for_remotes(queued, vec![remote], NOW).unwrap();
            let forward = Forward {
                station: "N7LEM".parse::<station::Id>().unwrap(),
                partner: Arc::new(ForwardRemoteConfig::new(remote)),
                packet: Arc::new(packet),
                messages: messagesd.client.forward(),
                now: Timestamp::UNIX_EPOCH,
                rng: StdRng::seed_from_u64(0),
            };
            let session = tokio::spawn(forward.run(CancellationToken::new()));
            sleep(Duration::from_secs(1)).await;
            assert_eq!(packetd.netrom_connects().len(), 1);
            Self { packetd, messagesd, session }
        }

        fn hears(&self, said: &'static [u8]) {
            self.packetd.send_on(0, Bytes::from_static(said));
        }

        async fn successes_and_failures(self) -> (u32, u32) {
            let ended = tokio::time::timeout(Duration::from_secs(3600), self.session).await;
            ended.expect("the program ends").unwrap().unwrap();
            let destinations = self.messagesd.client.hadr.destinations().await.unwrap();
            let [history] = &destinations[..] else { panic!("{destinations:?}") };
            let [partner] = &history.partners[..] else { panic!("{history:?}") };
            (partner.success_count, partner.fail_count)
        }
    }

    fn going_out(unsent: u32) -> Figures {
        Figures { bytes_sent: 1_000_000, unsent, ..Figures::default() }
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_stops_acknowledging_is_given_up_on_at_the_limit_and_has_failed() {
        let called = Called::with_mail(going_out(1)).await;
        called.packetd.hold_writes();
        called.hears(b"[FBB-7.0.10-FHB$]\rW1AW BBS>\r");
        let packetd = called.packetd.clone();
        let began = Instant::now();
        assert_eq!(called.successes_and_failures().await, (0, 1));
        assert_eq!(began.elapsed().as_secs(), 900);
        assert_eq!(packetd.aborts(0), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_proposal_is_flushed_once_when_the_turn_passes_to_the_partner() {
        let called = Called::with_mail(Figures::default()).await;
        called.hears(b"[FBB-7.0.10-FHB$]\rW1AW BBS>\r");
        let flushed = async {
            while called.packetd.flushes(0).is_empty() {
                sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(600), flushed).await.unwrap();
        sleep(Duration::from_secs(1)).await;
        let written = called.packetd.written(0);
        let proposed = String::from_utf8(written.concat()).unwrap();
        let last = proposed.trim_end_matches('\r').rsplit('\r').next().unwrap();
        assert!(last.starts_with("F> "), "{proposed:?}");
        assert_eq!(called.packetd.flushes(0), [written.len()]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_whose_output_is_still_going_out_when_the_limit_passes_is_waited_for() {
        let called = Called::with_mail(going_out(2)).await;
        called.hears(b"[FBB-7.0.10-FHB$]\rW1AW BBS>\r");
        for unsent in [1, 0] {
            sleep(Duration::from_secs(600)).await;
            called.packetd.figures_as(Some(going_out(unsent)));
        }
        sleep(Duration::from_secs(800)).await;
        called.hears(b"FS -\rFQ\r");
        assert_eq!(called.successes_and_failures().await, (1, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_hang_up_during_a_pause_ends_the_script_at_once() {
        let (mut ours, partner) = pair(4);
        let script = ["C RELAY".to_owned(), "PAUSE 30".to_owned(), "C W1AW".to_owned()];
        let began = Instant::now();
        let remote = "W1AW".parse::<station::Id>().unwrap();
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
            &"W1AW".parse::<station::Id>().unwrap(),
            &script,
            &mut ours,
            &urf::packetd::Protocol::none(),
            Timestamp::constant(12 * 3600, 0),
        )
        .await
        .unwrap();
        assert_eq!(completed.flags, ScriptFlags::default());
        let Received::Data(sent) = partner.recv().await else { panic!("no line") };
        assert_eq!(sent, Bytes::from_static(b"C W1AW\r"));
    }

    async fn scripted(script: &[&str], heard: Vec<Received>) -> Result<ScriptFlags, Error> {
        heard_then(script, heard, true).await
    }

    async fn heard_then(
        script: &[&str],
        heard: Vec<Received>,
        hang_up: bool,
    ) -> Result<ScriptFlags, Error> {
        let (near, _far) = pair(16);
        let (sender, _unread) = near.split();
        let (tx, rx) = mpsc::channel(heard.len().max(1));
        for received in heard {
            tx.send(received).await.unwrap();
        }
        let _held = (!hang_up).then_some(tx);
        let mut l4 = Circuit::new(sender, Box::new(urf::circuit::testing::Scripted(rx)));
        let lines: Vec<String> = script.iter().map(|line| (*line).to_owned()).collect();
        let remote = "W1AW".parse::<station::Id>().unwrap();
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
            Received::Terminal(urf::circuit::Terminal::Binary(false)),
            Received::Data(bytes::Bytes::from_static(b"*** CONNECTED")),
            Received::Data(bytes::Bytes::from_static(b" to W1AW\r")),
        ];
        assert_eq!(scripted(&["C RELAY", "C W1AW"], heard).await.unwrap(), ScriptFlags::default());
    }

    #[tokio::test]
    async fn a_script_awaiting_a_line_ends_on_a_reset_a_loss_or_a_close() {
        let ended = scripted(&["C RELAY", "C W1AW"], vec![Received::Reset(reset())]).await;
        assert!(matches!(&ended, Err(Error::Gone(Gone::Reset(r))) if *r == reset()), "{ended:?}");
        let ended = scripted(&["C RELAY", "C W1AW"], vec![Received::Lost(loss())]).await;
        assert!(matches!(&ended, Err(Error::Gone(Gone::Lost(l))) if *l == loss()), "{ended:?}");
        let ended = scripted(&["C RELAY", "C W1AW"], vec![]).await;
        assert!(matches!(ended, Err(Error::Gone(Gone::HungUp))), "{ended:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_script_ends_at_a_line_that_does_not_end() {
        let unended = Received::Data(Bytes::from(vec![b'a'; 1025]));
        let ended = scripted(&["C RELAY", "C W1AW"], vec![unended]).await;
        assert_eq!(
            ended.unwrap_err().to_string(),
            "a line is longer than 1024 octets during the script"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_script_pausing_ends_on_a_reset_a_loss_or_a_close() {
        let ended =
            scripted(&["PAUSE 5", "C RELAY", "C W1AW"], vec![Received::Reset(reset())]).await;
        assert!(matches!(&ended, Err(Error::Gone(Gone::Reset(r))) if *r == reset()), "{ended:?}");
        let ended = scripted(&["PAUSE 5", "C RELAY", "C W1AW"], vec![Received::Lost(loss())]).await;
        assert!(matches!(&ended, Err(Error::Gone(Gone::Lost(l))) if *l == loss()), "{ended:?}");
        let ended = scripted(&["PAUSE 5", "C RELAY", "C W1AW"], vec![]).await;
        assert!(matches!(ended, Err(Error::Gone(Gone::HungUp))), "{ended:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_heard_during_a_pause_is_read_as_the_lines_after_it() {
        let heard = vec![Received::Data(bytes::Bytes::from_static(b"*** CONNECTED to W1AW\r"))];
        assert_eq!(
            heard_then(&["PAUSE 5", "C RELAY", "C W1AW"], heard, false).await.unwrap(),
            ScriptFlags::default()
        );
    }
}
