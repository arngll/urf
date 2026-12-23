// SPDX-License-Identifier: ISC

use twmodem::psk::{coding::Code, constellation::SoftSymbol};

fn symbols() -> Vec<SoftSymbol> {
    let wire = [
        0xd7u8, 0x6a, 0xd1, 0x13, 0xc2, 0xb7, 0xab, 0x68, 0xce, 0x6f, 0x71, 0x2a, 0xfb, 0x25, 0x67,
        0xed, 0xd7, 0x70, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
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
        .flat_map(|&byte| twl2::bits::msb_first_of(byte))
        .chain([false; 29])
        .collect()
}

#[test]
fn live_viterbi_output_is_exact_across_chunk_boundaries() {
    let symbols = symbols();
    for chunk in [1, 7, 31, 128] {
        let mut decoder = Code::ViterbiK7.decoder();
        let actual: Vec<_> = symbols.chunks(chunk).flat_map(|part| decoder.decode(part)).collect();
        assert_eq!(actual, expected(), "chunk={chunk}");
    }
}

#[test]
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
