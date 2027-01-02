// SPDX-License-Identifier: ISC

use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;

use tokio::sync::oneshot;
use tokio::sync::oneshot::error::TryRecvError;

use super::*;
use crate::stop::{TRANSMITTERS_LIMIT, join_within};

struct Clock {
    start: Instant,
    elapsed: Duration,
}

impl super::Clock for Clock {
    fn now(&self) -> Instant {
        self.start + self.elapsed
    }

    fn sleep(&mut self, duration: Duration) {
        self.elapsed += duration;
    }
}

struct Radio(Arc<AtomicUsize>);

impl crate::ptt::Ptt for Radio {
    fn key(&mut self) -> anyhow::Result<()> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
}

struct Stalled;

impl AudioOutput for Stalled {
    fn write(&mut self, _: &[f32]) -> usize {
        0
    }

    fn unplayed(&self) -> Duration {
        Duration::ZERO
    }
}

fn transmitting() -> Transmitting {
    Transmitting {
        channel_id: "stopping-test".into(),
        modulations: vec![ModulationConfig::Afsk1200(vec![])],
        stream: MONO,
        tx_delay: None,
        tx_tail: None,
        il2p_fec_level_bit: config::FecLevelBit::Clear,
    }
}

fn queue(
    requests: &mpsc::Sender<TxRequest>,
    framing: config::Framing,
) -> oneshot::Receiver<TxResult> {
    let (reply, response) = oneshot::channel();
    let payload = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0stopping";
    requests
        .send(TxRequest {
            payload: bytes::Bytes::from_static(payload),
            framing,
            modulation: Modulation::Afsk1200,
            skip_persistence: false,
            deadline: None,
            reply,
        })
        .unwrap();
    response
}

struct Stopped {
    keyings: usize,
    replies: Vec<Result<TxResult, TryRecvError>>,
}

fn stop_with_queued(
    audio: impl AudioOutput,
    carrier: bool,
    framings: &[config::Framing],
) -> Stopped {
    let transmitter = on_a_clear_channel(audio);
    transmitter.dcd.store(carrier, Ordering::Relaxed);
    stop_with_queued_on(transmitter, framings)
}

fn stop_with_queued_on(mut transmitter: Transmitter, framings: &[config::Framing]) -> Stopped {
    let (requests, receiver) = mpsc::channel();
    let responses: Vec<_> = framings.iter().map(|&framing| queue(&requests, framing)).collect();
    let keyings = Arc::new(AtomicUsize::new(0));
    let start = Instant::now();
    transmitter.clock = Box::new(Clock { start, elapsed: Duration::ZERO });
    transmitter.ptt = Box::new(Radio(keyings.clone()));
    transmitter.stop.ask(start);
    run_tx(&transmitting(), transmitter, &receiver);
    drop(receiver);
    Stopped {
        keyings: keyings.load(Ordering::Relaxed),
        replies: responses.into_iter().map(|mut response| response.try_recv()).collect(),
    }
}

#[test]
fn an_idle_tx_thread_stops_while_a_client_can_still_send_to_it() {
    let (requests, receiver) = mpsc::channel();
    let (output, _input) = twaudio::backend::loopback_pair(16);
    let transmitter = on_a_clear_channel(output);
    let stop = transmitter.stop.clone();
    let thread = std::thread::spawn(move || run_tx(&transmitting(), transmitter, &receiver));
    stop.ask(Instant::now());
    assert_eq!(join_within(vec![thread], TRANSMITTERS_LIMIT), Vec::<String>::new());
    drop(requests);
}

#[test]
fn frames_queued_before_the_stop_are_sent() {
    let (output, _input) = twaudio::backend::loopback_pair(1 << 21);
    let stopped = stop_with_queued(output, false, &[config::Framing::Hdlc, config::Framing::Fx25]);
    assert_eq!(stopped.keyings, 2);
    assert_eq!(stopped.replies, [Ok(TxResult::Accepted), Ok(TxResult::Accepted)]);
}

#[test]
fn a_frame_waiting_for_a_carrier_that_never_drops_is_refused_unsent() {
    let (output, _input) = twaudio::backend::loopback_pair(1 << 21);
    let stopped = stop_with_queued(output, true, &[config::Framing::Hdlc]);
    assert_eq!(stopped.keyings, 0);
    assert_eq!(
        stopped.replies,
        [Ok(TxResult::Error("timberwolf stopped before the channel was clear".into()))]
    );
}

#[test]
fn a_full_duplex_channel_does_not_key_while_its_card_is_closed() {
    let (output, _input) = twaudio::backend::loopback_pair(1 << 21);
    let mut transmitter = on_a_clear_channel(output);
    transmitter.access.duplex = Duplex::Full;
    transmitter.output.close();
    let stopped = stop_with_queued_on(transmitter, &[config::Framing::Hdlc]);
    assert_eq!(stopped.keyings, 0);
    assert_eq!(
        stopped.replies,
        [Ok(TxResult::Error("timberwolf stopped before the channel was clear".into()))]
    );
}

#[test]
fn a_stalled_output_holds_up_a_stop_for_one_transmission_and_not_for_the_queue() {
    let framings = [config::Framing::Hdlc, config::Framing::Fx25, config::Framing::Hdlc];
    let stopped = stop_with_queued(Stalled, false, &framings);
    assert_eq!(stopped.keyings, 1);
    assert_eq!(
        stopped.replies,
        [
            Ok(TxResult::Error("the sound card has stopped playing".into())),
            Ok(TxResult::Error("timberwolf stopped before the channel was clear".into())),
            Err(TryRecvError::Closed),
        ]
    );
}
