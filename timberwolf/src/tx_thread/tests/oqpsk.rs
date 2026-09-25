// SPDX-License-Identifier: MIT

use super::*;

fn encoder(oqpsk: bool, sps: usize) -> TxEncoder {
    let psk = config::PskConfig {
        symbol_rate: 48000.0 / sps as f32,
        rrc_alpha: 0.25,
        fec: config::FecType::None,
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

#[test]
#[ignore]
fn oqpsk_delays_q_by_half_a_symbol() {
    let bits: Vec<bool> = (0..256).map(|i| (i * 7 + 3) % 11 < 5).collect();
    for sps in [3, 4, 30] {
        let reference = encoder(false, sps).encode(&bits);
        let actual = encoder(true, sps).encode(&bits);
        assert_eq!(actual.len(), 256 * sps);
        let whole = sps / 2;
        let fraction = (sps % 2) as f32 / 2.0;
        for (n, pair) in actual.as_chunks::<2>().0.iter().enumerate() {
            let q = |back| n.checked_sub(back).map_or(0.0, |k| reference[2 * k + 1]);
            let expected_q = (1.0 - fraction) * q(whole) + fraction * q(whole + 1);
            assert_eq!(pair[0], reference[2 * n]);
            assert!((pair[1] - expected_q).abs() < 1e-7, "sps={sps}, sample={n}");
        }
    }
}

#[test]
#[ignore]
fn oqpsk_offset_survives_encode_boundaries() {
    let bits: Vec<bool> = (0..256).map(|i| (i * 7 + 3) % 11 < 5).collect();
    for sps in [3, 4, 30] {
        let expected = encoder(true, sps).encode(&bits);
        let mut tx = encoder(true, sps);
        let actual: Vec<f32> = bits.chunks(14).flat_map(|chunk| tx.encode(chunk)).collect();
        assert_eq!(actual, expected);
    }
}
