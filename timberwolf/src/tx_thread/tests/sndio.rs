// SPDX-License-Identifier: ISC

use std::thread;

use super::burst::{FIRST, on_afsk};
use super::legacy::receive;
use super::*;
use twaudio::backend::{AudioBackend, loopback_pair};
use twaudio::cpal_backend::CpalBackend;

const PERIOD: Duration = Duration::from_millis(10);
const PERIODS_RECORDED: usize = 300;

#[test]
#[ignore = "needs sndiod with a monitor device snd/mon: sndiod -s default -m play,mon -s mon"]
fn a_frame_played_on_an_openbsd_sound_card_is_received_from_its_monitor_device() {
    let backend = CpalBackend::new();
    let mut input = backend.open_input("snd/mon", &MONO).unwrap();
    let mut transmitter = on_a_clear_channel(loopback_pair(1).0);
    transmitter.output = Output::new(backend.open_output("snd/default", &MONO).unwrap());

    let (requests, receiver) = std::sync::mpsc::channel();
    let (reply, mut response) = tokio::sync::oneshot::channel();
    requests
        .send(TxRequest {
            payload: bytes::Bytes::from_static(FIRST),
            framing: config::Framing::Hdlc,
            modulation: Modulation::Afsk1200,
            skip_persistence: false,
            deadline: None,
            reply,
        })
        .unwrap();
    drop(requests);
    let sending = thread::spawn(move || {
        run_tx(&on_afsk(config::FecLevelBit::Clear), transmitter, &receiver);
    });

    let mut heard = Vec::new();
    let mut samples = [0.0; 4800];
    for _ in 0..PERIODS_RECORDED {
        thread::sleep(PERIOD);
        let count = input.read(&mut samples);
        heard.extend_from_slice(&samples[..count]);
    }
    sending.join().unwrap();

    assert_eq!(response.try_recv().unwrap(), TxResult::Accepted);
    assert_eq!(
        receive(&ModulationConfig::Afsk1200(vec![]), config::Framing::Hdlc, &heard, 1024),
        [(modem_api::Framing::Hdlc as i32, FIRST.to_vec())]
    );
}
