// SPDX-License-Identifier: MIT

use twmodem::psk::{coding::Code, constellation::SoftSymbol};

fn symbols() -> Vec<SoftSymbol> {
    let wire = [
        0xc6u8, 0xd6, 0xbb, 0x78, 0xf0, 0x9e, 0x16, 0x19, 0x30, 0x9b, 0xef, 0x89, 0x7e, 0x06, 0xa5,
        0x34, 0x8a, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    wire.iter()
        .flat_map(|byte| {
            [6, 4, 2, 0].map(|shift| {
                let bits = (byte >> shift) & 3;
                SoftSymbol {
                    bits,
                    num_bits: 2,
                    llr: [
                        if bits & 2 == 0 { 1.0 } else { -1.0 },
                        if bits & 1 == 0 { 1.0 } else { -1.0 },
                        0.0,
                    ],
                }
            })
        })
        .collect()
}

fn expected() -> Vec<bool> {
    [0xd3u8, 0x91, 0x27, 0xa6, 0x5c, 0xe0, 0x4b, 0x7d]
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |bit| byte & (1 << bit) != 0))
        .chain([false; 29])
        .collect()
}

#[test]
#[ignore]
fn live_viterbi_output_is_exact_across_chunk_boundaries() {
    let symbols = symbols();
    for chunk in [1, 7, 31, 128] {
        let mut decoder = Code::ViterbiK7.decoder();
        let actual: Vec<_> = symbols
            .chunks(chunk)
            .flat_map(|part| decoder.decode(part))
            .collect();
        assert_eq!(actual, expected(), "chunk={chunk}");
    }
}

#[test]
#[ignore]
fn empty_chunks_preserve_traceback_and_metrics() {
    let symbols = symbols();
    let mut decoder = Code::ViterbiK7.decoder();
    assert_eq!(decoder.decode(&symbols[..35]), Vec::<bool>::new());
    assert_eq!(decoder.decode(&[]), Vec::<bool>::new());
    let mut actual = decoder.decode(&symbols[35..64]);
    assert_eq!(decoder.decode(&[]), Vec::<bool>::new());
    actual.extend(decoder.decode(&symbols[64..]));
    assert_eq!(actual, expected());
}
