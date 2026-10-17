// SPDX-License-Identifier: ISC

use super::*;
use twaudio::iq_adapter::IqMode;
use twmodem::channel::Signal;

const FRAME: &[u8] =
    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0Heard on a channel of its own.";

fn on_air(modulation: &config::ModulationConfig, iq: IqMode) -> Vec<f32> {
    let air = modulation.modem();
    let framing = config::Framing::Hdlc;
    let bits = twmodem::framing::burst(
        &twmodem::framing::preamble(framing, air, None),
        &[twmodem::framing::frame(FRAME, framing).unwrap()],
        &twmodem::framing::tail(framing, air, None),
    );
    match twmodem::channel::Tx::new(air, 48000.0).burst(&bits, framing) {
        Signal::Real(samples) => samples,
        Signal::Iq(samples) => {
            let mut real = vec![0.0; samples.len() * 2];
            let len = IqAdapter::new(iq, 48000.0).from_iq(&samples, &mut real);
            real.truncate(len);
            real
        }
    }
}

fn heard(modulation: config::ModulationConfig, samples: &[f32]) -> Vec<Vec<u8>> {
    let (audio_tx, audio_rx) = channel::unbounded();
    for chunk in samples.chunks(CHUNK_SIZE) {
        audio_tx.send(Arc::from(chunk)).unwrap();
    }
    drop(audio_tx);
    let (frame_tx, mut frame_rx) = broadcast::channel(16);
    run_channel(
        "air-test".into(),
        modulation,
        vec![config::Framing::Hdlc],
        48000,
        audio_rx,
        frame_tx,
        Arc::new(Mutex::new(ChannelTelemetry::new())),
    );
    let mut frames = Vec::new();
    while let Ok(frame) = frame_rx.try_recv() {
        frames.push(frame.payload.to_vec());
    }
    frames
}

#[test]
fn a_channel_with_an_afsk_path_of_its_own_hears_a_frame() {
    let modulation = config::ModulationConfig::Afsk1200(vec![config::AfskPathConfig {
        pre_emphasis: false,
        dc_block: false,
        agc: false,
        window: 1.0,
        phase_correction: 0.1,
    }]);
    let samples = on_air(&modulation, IqMode::Direct);
    assert_eq!(heard(modulation, &samples), vec![FRAME.to_vec()]);
}

#[test]
fn a_psk_channel_on_a_carrier_hears_a_frame_sent_on_that_carrier() {
    let carrier = twaudio::iq_adapter::IqMode::Carrier { carrier_hz: 1700.0 };
    let modulation = config::ModulationConfig::Qpsk(config::PskConfig {
        symbol_rate: 1200.0,
        rrc_alpha: 0.25,
        fec: twmodem::psk::coding::Code::None,
        baseband: carrier,
    });
    let samples = on_air(&modulation, IqMode::Carrier { carrier_hz: 1700.0 });
    assert_eq!(heard(modulation, &samples), vec![FRAME.to_vec()]);
}
