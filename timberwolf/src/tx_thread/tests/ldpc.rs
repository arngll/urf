// SPDX-License-Identifier: ISC

use super::*;

fn bits(bytes: &[u8]) -> Vec<bool> {
    twl2::bits::msb_first(bytes).collect()
}

fn encoder(fec: twmodem::psk::coding::Code, oqpsk: bool, rate: f32) -> TxEncoder {
    let psk = config::PskConfig {
        symbol_rate: rate,
        rrc_alpha: 0.25,
        fec,
        baseband: twaudio::iq_adapter::IqMode::Direct,
    };
    let modulation = if oqpsk { ModulationConfig::Oqpsk(psk) } else { ModulationConfig::Qpsk(psk) };
    let stream = stream_for(&modulation);
    let kind = modulation.modulation_type();
    build_encoders(&[modulation], stream).remove(&kind).unwrap()
}

fn expected(data: &[u8], parity: &[u8], oqpsk: bool, rate: f32) -> Vec<f32> {
    let marker = [0x03, 0x47, 0x76, 0xc7, 0x27, 0x28, 0x95, 0xb0];
    let wire: Vec<u8> = marker.iter().chain(data).chain(parity).chain(&[0; 8]).copied().collect();
    encoder(twmodem::psk::coding::Code::None, oqpsk, rate)
        .burst(&bits(&wire), config::Framing::Hdlc)
}

#[test]
fn configured_ldpc_transmits_the_exact_upstream_codeword() {
    let data: Vec<u8> = (0..32).collect();
    let parity = [
        0xbc, 0x92, 0x1c, 0x98, 0xcc, 0xe2, 0x6c, 0xe8, 0x12, 0x3a, 0x97, 0xff, 0x73, 0x5b, 0xf6,
        0x9e, 0x08, 0xcb, 0x48, 0xc4, 0xc3, 0x00, 0x83, 0x0f, 0x30, 0xe0, 0x98, 0x59, 0xd6, 0x06,
        0x7e, 0xbf,
    ];
    for oqpsk in [false, true] {
        for rate in [1600.0, 16000.0] {
            let actual = encoder(twmodem::psk::coding::Code::LdpcTc512, oqpsk, rate)
                .burst(&bits(&data), config::Framing::Hdlc);
            let samples_per_symbol = (48000.0 / rate) as usize;
            let stagger = if oqpsk { samples_per_symbol.div_ceil(2) } else { 0 };
            assert_eq!(actual.len(), 640 * samples_per_symbol + 2 * (64 + stagger));
            assert_eq!(actual, expected(&data, &parity, oqpsk, rate));
        }
    }
}

#[test]
fn configured_ldpc_pads_a_partial_information_block() {
    let actual = encoder(twmodem::psk::coding::Code::LdpcTc512, false, 16000.0)
        .burst(&[false; 17], config::Framing::Hdlc);
    assert_eq!(actual.len(), 1920 + 2 * 64);
    assert_eq!(actual, expected(&[0; 32], &[0; 32], false, 16000.0));
}
