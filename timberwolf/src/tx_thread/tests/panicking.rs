// SPDX-License-Identifier: ISC

use std::sync::Mutex;

use super::*;
use crate::stop::{TRANSMITTERS_LIMIT, join_within, spawn};

struct Broken;

impl AudioOutput for Broken {
    fn write(&mut self, _: &[f32]) -> usize {
        panic!("the driver is broken")
    }

    fn unplayed(&self) -> Duration {
        Duration::ZERO
    }
}

struct Radio(Arc<Mutex<Vec<bool>>>);

impl crate::ptt::Ptt for Radio {
    fn key(&mut self) -> anyhow::Result<()> {
        self.0.lock().unwrap().push(true);
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        self.0.lock().unwrap().push(false);
        Ok(())
    }
}

#[test]
fn a_tx_thread_that_panics_while_keyed_has_unkeyed_before_the_panic_is_reported() {
    let keyed = Arc::new(Mutex::new(Vec::new()));
    let mut transmitter = on_a_clear_channel(Broken);
    transmitter.ptt = Box::new(Radio(keyed.clone()));
    let ptt_active = transmitter.ptt_active.clone();
    let (failed, mut failures) = tokio::sync::mpsc::unbounded_channel();

    let thread = spawn("vhf-tx".to_owned(), failed, move || {
        transmitter.play(&[0.0; 4], "vhf");
        Ok(())
    })
    .unwrap();

    let failure = failures.blocking_recv().unwrap();
    assert_eq!(*keyed.lock().unwrap(), [true, false]);
    assert!(!ptt_active.load(Ordering::Relaxed));
    assert_eq!(failure.to_string(), "thread vhf-tx panicked: the driver is broken");
    assert_eq!(join_within(vec![thread], TRANSMITTERS_LIMIT), Vec::<String>::new());
}
