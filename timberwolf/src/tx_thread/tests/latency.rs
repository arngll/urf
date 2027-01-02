// SPDX-License-Identifier: ISC

use std::sync::Mutex;

use super::*;

#[derive(Clone)]
struct Clock {
    start: Instant,
    elapsed: Arc<Mutex<Duration>>,
}

impl Clock {
    fn new() -> Self {
        Self { start: Instant::now(), elapsed: Arc::default() }
    }

    fn elapsed(&self) -> Duration {
        *self.elapsed.lock().unwrap()
    }
}

impl super::Clock for Clock {
    fn now(&self) -> Instant {
        self.start + self.elapsed()
    }

    fn sleep(&mut self, duration: Duration) {
        *self.elapsed.lock().unwrap() += duration;
    }
}

const LATENCY: Duration = Duration::from_millis(200);

struct BufferedCard {
    clock: Clock,
    sounding_until: Duration,
}

impl AudioOutput for BufferedCard {
    fn write(&mut self, buf: &[f32]) -> usize {
        let starts = self.sounding_until.max(self.clock.elapsed() + LATENCY);
        self.sounding_until = starts + Duration::from_secs_f64(buf.len() as f64 / 48000.0);
        buf.len()
    }

    fn unplayed(&self) -> Duration {
        self.sounding_until.saturating_sub(self.clock.elapsed())
    }

    fn runs_dry_in(&self) -> Duration {
        self.unplayed().saturating_sub(LATENCY)
    }
}

struct Radio {
    clock: Clock,
    keyed_at: Duration,
    keyings: Arc<Mutex<Vec<Duration>>>,
}

impl crate::ptt::Ptt for Radio {
    fn key(&mut self) -> anyhow::Result<()> {
        self.keyed_at = self.clock.elapsed();
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        self.keyings.lock().unwrap().push(self.clock.elapsed() - self.keyed_at);
        Ok(())
    }
}

#[test]
fn a_full_burst_plays_to_its_end_on_a_card_that_buffers() {
    let clock = Clock::new();
    let keyings = Arc::new(Mutex::new(Vec::new()));
    let mut transmitter =
        on_a_clear_channel(BufferedCard { clock: clock.clone(), sounding_until: Duration::ZERO });
    transmitter.clock = Box::new(clock.clone());
    transmitter.ptt = Box::new(Radio { clock, keyed_at: Duration::ZERO, keyings: keyings.clone() });

    let (requests, receiver) = std::sync::mpsc::channel();
    let mut responses = Vec::new();
    for _ in 0..2 {
        let (reply, response) = tokio::sync::oneshot::channel();
        requests
            .send(TxRequest {
                payload: bytes::Bytes::from_static(&[0; 345]),
                framing: config::Framing::Hdlc,
                modulation: Modulation::Afsk1200,
                skip_persistence: false,
                deadline: None,
                reply,
            })
            .unwrap();
        responses.push(response);
    }
    drop(requests);
    let channel = Transmitting {
        channel_id: "latency-test".into(),
        modulations: vec![ModulationConfig::Afsk1200(vec![])],
        stream: MONO,
        tx_delay: None,
        tx_tail: None,
        il2p_fec_level_bit: config::FecLevelBit::Clear,
    };
    run_tx(&channel, transmitter, &receiver);

    let replies: Vec<TxResult> =
        responses.into_iter().map(|mut response| response.try_recv().unwrap()).collect();
    assert_eq!(replies, [TxResult::Accepted, TxResult::Accepted]);
    let keyings = keyings.lock().unwrap();
    assert_eq!(keyings.len(), 2);
    assert!(keyings.iter().all(|&keyed| keyed < ANTI_HOGGING_LIMIT), "{keyings:?}");
}
