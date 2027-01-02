// SPDX-License-Identifier: ISC

use super::*;
use twaudio::backend::{AudioInput, loopback_pair};
use twmodem::channel::Tx;

const FRAME: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0stereo";
const HDLC: config::Framing = config::Framing::Hdlc;
const LOOPBACK_SAMPLES: usize = 1 << 17;

fn direct_qpsk() -> ModulationConfig {
    ModulationConfig::Qpsk(config::PskConfig {
        symbol_rate: 16000.0,
        rrc_alpha: 0.25,
        fec: twmodem::psk::coding::Code::None,
        baseband: IqMode::Direct,
    })
}

fn carrier_oqpsk() -> ModulationConfig {
    ModulationConfig::Oqpsk(config::PskConfig {
        symbol_rate: 1200.0,
        rrc_alpha: 0.25,
        fec: twmodem::psk::coding::Code::None,
        baseband: IqMode::Carrier { carrier_hz: 1700.0 },
    })
}

fn sent_in_stereo(modulation: Modulation) -> Vec<[f32; 2]> {
    let (output, mut input) = loopback_pair(LOOPBACK_SAMPLES);
    let (requests, receiver) = std::sync::mpsc::channel();
    let (reply, mut response) = tokio::sync::oneshot::channel();
    requests
        .send(TxRequest {
            payload: bytes::Bytes::from_static(FRAME),
            framing: HDLC,
            modulation,
            skip_persistence: false,
            deadline: None,
            reply,
        })
        .unwrap();
    drop(requests);
    run_tx(
        &Transmitting {
            channel_id: "stereo-test".into(),
            modulations: vec![ModulationConfig::Afsk1200(vec![]), direct_qpsk(), carrier_oqpsk()],
            stream: StreamConfig { sample_rate: 48000, channels: Channels::Stereo },
            tx_delay: None,
            tx_tail: None,
            il2p_fec_level_bit: config::FecLevelBit::Clear,
        },
        on_a_clear_channel(output),
        &receiver,
    );
    assert_eq!(response.try_recv().unwrap(), TxResult::Accepted);
    let mut samples = vec![0.0; LOOPBACK_SAMPLES];
    let count = input.read(&mut samples);
    let (pairs, odd) = samples[..count].as_chunks::<2>();
    assert!(odd.is_empty());
    pairs.to_vec()
}

fn modulated(modulation: &ModulationConfig) -> Signal {
    let air = modulation.modem();
    let bits = framing::burst(
        &framing::preamble(HDLC, air, None),
        &[framing::frame(FRAME, HDLC, config::FecLevelBit::Clear).unwrap()],
        &framing::tail(HDLC, air, None),
    );
    Tx::new(air, 48000.0).burst(&bits, HDLC)
}

#[test]
fn afsk_goes_out_on_the_first_channel_of_a_stereo_output() {
    let Signal::Real(audio) = modulated(&ModulationConfig::Afsk1200(vec![])) else {
        panic!("AFSK is real audio");
    };
    let expected: Vec<[f32; 2]> = audio.into_iter().map(|sample| [sample, 0.0]).collect();
    assert_eq!(sent_in_stereo(Modulation::Afsk1200), expected);
}

#[test]
fn psk_on_a_carrier_goes_out_on_the_first_channel_of_a_stereo_output() {
    let Signal::Iq(baseband) = modulated(&carrier_oqpsk()) else {
        panic!("PSK is complex baseband");
    };
    let mut audio = vec![0.0; baseband.len()];
    IqAdapter::new(IqMode::Carrier { carrier_hz: 1700.0 }, 48000.0).from_iq(&baseband, &mut audio);
    let expected: Vec<[f32; 2]> = audio.into_iter().map(|sample| [sample, 0.0]).collect();
    assert_eq!(sent_in_stereo(Modulation::Oqpsk), expected);
}

#[test]
fn psk_with_direct_baseband_goes_out_as_i_and_q() {
    let Signal::Iq(baseband) = modulated(&direct_qpsk()) else {
        panic!("PSK is complex baseband");
    };
    let expected: Vec<[f32; 2]> = baseband.iter().map(|sample| [sample.re, sample.im]).collect();
    assert_eq!(sent_in_stereo(Modulation::Qpsk), expected);
}
