// SPDX-License-Identifier: MIT

use super::*;

#[test]
#[ignore]
fn complete_psk_pulse_includes_filter_and_stagger_tail() {
    let pulse: [f32; 65] = [
        0.000576139,
        0.001270738,
        0.000131264,
        -0.001254997,
        -0.000754556,
        0.001020994,
        0.001316223,
        -0.000652509,
        -0.002062719,
        -0.000374682,
        0.002468117,
        0.002187844,
        -0.001495603,
        -0.003580367,
        -0.000618816,
        0.003513456,
        0.002367533,
        -0.003062981,
        -0.004076201,
        0.003_084_7,
        0.008663418,
        0.000688911,
        -0.014986136,
        -0.015314905,
        0.010632377,
        0.037103507,
        0.021658546,
        -0.039_594_17,
        -0.083540106,
        -0.026225074,
        0.148_294_45,
        0.347_964_9,
        0.436_141_76,
        0.347_964_9,
        0.148_294_45,
        -0.026225074,
        -0.083540106,
        -0.039_594_17,
        0.021658546,
        0.037103507,
        0.010632377,
        -0.015314905,
        -0.014986136,
        0.000688911,
        0.008663418,
        0.003_084_7,
        -0.004076201,
        -0.003062981,
        0.002367533,
        0.003513456,
        -0.000618816,
        -0.003580367,
        -0.001495603,
        0.002187844,
        0.002468117,
        -0.000374682,
        -0.002062719,
        -0.000652509,
        0.001316223,
        0.001020994,
        -0.000754556,
        -0.001254997,
        0.000131264,
        0.001270738,
        0.000576139,
    ];
    for oqpsk in [false, true] {
        let psk = config::PskConfig {
            symbol_rate: 16000.0,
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
        let mut encoder = build_encoders(&[modulation], 48000.0)
            .remove(&kind)
            .unwrap();
        let actual = encoder.encode_frame(&[false, false], config::Framing::Hdlc);
        let length = if oqpsk { 69 } else { 67 };
        let at = |index: Option<usize>| index.and_then(|n| pulse.get(n)).copied().unwrap_or(0.0);
        let expected: Vec<f32> = (0..length)
            .flat_map(|n: usize| {
                let i = at(Some(n));
                let q = if oqpsk {
                    (at(n.checked_sub(1)) + at(n.checked_sub(2))) / 2.0
                } else {
                    i
                };
                [i, q]
            })
            .collect();
        assert_eq!(actual.len(), expected.len());
        for (n, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
            assert!(
                (actual - expected).abs() < 1e-6,
                "oqpsk={oqpsk}, sample={n}: {actual} != {expected}"
            );
        }
        assert_eq!(
            encoder.encode_frame(&[false, false], config::Framing::Hdlc),
            actual
        );
    }
}
