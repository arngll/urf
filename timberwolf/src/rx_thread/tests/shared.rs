// SPDX-License-Identifier: ISC

use super::*;
use twaudio::iq_adapter::IqMode;
use twmodem::channel::Signal;

const FRAME: &[u8] =
    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0On the first of two channels.";
const HDLC: config::Framing = config::Framing::Hdlc;
const STEREO: StreamConfig = StreamConfig { sample_rate: 48000, channels: Channels::Stereo };

fn mono(modulation: &config::ModulationConfig, carrier: IqMode) -> Vec<f32> {
    let air = modulation.modem();
    let bits = twmodem::framing::burst(
        &twmodem::framing::preamble(HDLC, air, None),
        &[twmodem::framing::frame(FRAME, HDLC, config::FecLevelBit::Clear).unwrap()],
        &twmodem::framing::tail(HDLC, air, None),
    );
    match twmodem::channel::Tx::new(air, 48000.0).burst(&bits, HDLC) {
        Signal::Real(samples) => samples,
        Signal::Iq(baseband) => {
            let mut real = vec![0.0; baseband.len()];
            IqAdapter::new(carrier, 48000.0).from_iq(&baseband, &mut real);
            real
        }
    }
}

fn heard_on_the_first_channel(
    modulation: &config::ModulationConfig,
    first: &[f32],
) -> Vec<Vec<u8>> {
    let interleaved: Vec<f32> = first.iter().flat_map(|&sample| [sample, 0.0]).collect();
    received_from(STEREO, modulation, &[HDLC], &interleaved, CHUNK_SIZE * 2)
        .into_iter()
        .map(|frame| frame.payload.to_vec())
        .collect()
}

#[test]
fn afsk_is_heard_on_the_first_channel_of_a_stereo_input() {
    let afsk = config::ModulationConfig::Afsk1200(vec![]);
    let audio = mono(&afsk, IqMode::Direct);
    assert_eq!(heard_on_the_first_channel(&afsk, &audio), vec![FRAME.to_vec()]);
}

#[test]
fn g3ruh_is_heard_on_the_first_channel_of_a_stereo_input() {
    let g3ruh = config::ModulationConfig::G3ruh9600;
    let audio = mono(&g3ruh, IqMode::Direct);
    assert_eq!(heard_on_the_first_channel(&g3ruh, &audio), vec![FRAME.to_vec()]);
}

#[test]
fn psk_on_a_carrier_is_heard_on_the_first_channel_of_a_stereo_input() {
    let carrier = IqMode::Carrier { carrier_hz: 1700.0 };
    let qpsk = config::ModulationConfig::Qpsk(config::PskConfig {
        symbol_rate: 1200.0,
        rrc_alpha: 0.25,
        fec: twmodem::psk::coding::Code::None,
        baseband: carrier,
    });
    let audio = mono(&qpsk, carrier);
    assert_eq!(heard_on_the_first_channel(&qpsk, &audio), vec![FRAME.to_vec()]);
}
