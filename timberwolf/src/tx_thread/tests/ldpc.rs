// SPDX-License-Identifier: MIT

use super::*;

fn bits(bytes: &[u8]) -> Vec<bool> {
    bytes
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |n| byte & (1 << n) != 0))
        .collect()
}

fn encoder(fec: config::FecType, oqpsk: bool, rate: f32) -> TxEncoder {
    let psk = config::PskConfig {
        symbol_rate: rate,
        rrc_alpha: 0.25,
        fec,
        baseband: config::BasebandMode::Direct,
    };
    let modulation = if oqpsk {
        ModulationConfig::Oqpsk(psk)
    } else {
        ModulationConfig::Qpsk(psk)
    };
    let kind = modulation.modulation_type();
    build_encoders(&[modulation], 48000.0)
        .remove(&kind)
        .unwrap()
}

fn expected(data: &[u8], parity: &[u8], oqpsk: bool, rate: f32) -> Vec<f32> {
    let marker = [0x03, 0x47, 0x76, 0xc7, 0x27, 0x28, 0x95, 0xb0];
    let wire: Vec<u8> = marker
        .iter()
        .chain(data)
        .chain(parity)
        .chain(&marker)
        .copied()
        .collect();
    encoder(config::FecType::None, oqpsk, rate).encode(&bits(&wire))
}

#[test]
#[ignore]
fn configured_ldpc_transmits_the_exact_upstream_codeword() {
    let data: Vec<u8> = (0..32).collect();
    let parity = [
        0xbc, 0x92, 0x1c, 0x98, 0xcc, 0xe2, 0x6c, 0xe8, 0x12, 0x3a, 0x97, 0xff, 0x73, 0x5b, 0xf6,
        0x9e, 0x08, 0xcb, 0x48, 0xc4, 0xc3, 0x00, 0x83, 0x0f, 0x30, 0xe0, 0x98, 0x59, 0xd6, 0x06,
        0x7e, 0xbf,
    ];
    for oqpsk in [false, true] {
        for rate in [1600.0, 16000.0] {
            let actual = encoder(config::FecType::LdpcTc512, oqpsk, rate).encode(&bits(&data));
            assert_eq!(actual.len(), (640.0 * 48000.0 / rate) as usize);
            assert_eq!(actual, expected(&data, &parity, oqpsk, rate));
        }
    }
}

#[test]
#[ignore]
fn configured_ldpc_pads_a_partial_information_block() {
    let actual = encoder(config::FecType::LdpcTc512, false, 16000.0).encode(&[false; 17]);
    assert_eq!(actual.len(), 1920);
    assert_eq!(actual, expected(&[0; 32], &[0; 32], false, 16000.0));
}
