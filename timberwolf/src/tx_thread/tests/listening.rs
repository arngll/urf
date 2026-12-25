// SPDX-License-Identifier: ISC

use std::sync::Mutex;

use super::*;

const CARRIER_FROM: Duration = Duration::from_millis(50);
const CARRIER_UNTIL: Duration = Duration::from_millis(450);

struct Clock {
    start: Instant,
    elapsed: Arc<Mutex<Duration>>,
    dcd: Arc<AtomicBool>,
}

impl super::Clock for Clock {
    fn now(&self) -> Instant {
        self.start + *self.elapsed.lock().unwrap()
    }

    fn sleep(&mut self, duration: Duration) {
        let mut elapsed = self.elapsed.lock().unwrap();
        *elapsed += duration;
        self.dcd.store((CARRIER_FROM..CARRIER_UNTIL).contains(&*elapsed), Ordering::Relaxed);
    }
}

struct Radio {
    elapsed: Arc<Mutex<Duration>>,
    keyed_at: Arc<Mutex<Vec<Duration>>>,
}

impl crate::ptt::Ptt for Radio {
    fn key(&mut self) -> anyhow::Result<()> {
        self.keyed_at.lock().unwrap().push(*self.elapsed.lock().unwrap());
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
}

#[test]
fn a_station_listens_for_a_slot_after_a_transmission_before_it_keys_again() {
    let elapsed = Arc::new(Mutex::new(Duration::ZERO));
    let keyed_at = Arc::new(Mutex::new(Vec::new()));
    let (output, _input) = twaudio::backend::loopback_pair(1 << 21);
    let mut transmitter = on_a_clear_channel(output);
    transmitter.clock = Box::new(Clock {
        start: Instant::now(),
        elapsed: elapsed.clone(),
        dcd: transmitter.dcd.clone(),
    });
    transmitter.ptt = Box::new(Radio { elapsed, keyed_at: keyed_at.clone() });

    let (requests, receiver) = std::sync::mpsc::channel();
    for framing in [config::Framing::Hdlc, config::Framing::Fx25] {
        requests
            .send(TxRequest {
                payload: bytes::Bytes::from_static(
                    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0listening",
                ),
                framing,
                modulation: Modulation::Afsk1200,
                reply: tokio::sync::oneshot::channel().0,
            })
            .unwrap();
    }
    drop(requests);
    let channel = Transmitting {
        channel_id: "listening-test".into(),
        modulations: vec![ModulationConfig::Afsk1200(vec![])],
        stream: MONO,
        tx_delay: None,
        tx_tail: None,
        il2p_fec_level_bit: config::FecLevelBit::Clear,
    };
    run_tx(&channel, transmitter, &receiver);

    assert_eq!(*keyed_at.lock().unwrap(), [Duration::ZERO, Duration::from_millis(500)]);
}
