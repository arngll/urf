// SPDX-License-Identifier: ISC

//! The PSK channel codes as theorems: each decoder returns what its
//! code took from a clean QPSK channel, and decides on any soft symbols
//! the constellations make without panicking.

use proptest::prelude::*;

use super::{Code, SoftSymbol};

/// The Viterbi stream's traceback: the symbols it holds before it
/// decides the first bit.
const TRACEBACK: usize = 35;

/// The zeros that drive the convolutional encoder back to state 0.
const TAIL: usize = 6;

/// The bits a marked LDPC stream codeword carries.
const LDPC_BLOCK: usize = 256;

/// The codes, drawn by index: `Code` has no `Debug` to report a case by.
const CODES: [Code; 3] = [Code::None, Code::ViterbiK7, Code::LdpcTc512];

/// Clean QPSK symbols for `bits`, two to a symbol, the last padded
/// with a zero.
fn qpsk(bits: &[bool]) -> Vec<SoftSymbol> {
    let llr = |bit: bool| if bit { -1.0 } else { 1.0 };
    bits.chunks(2)
        .map(|pair| {
            let (first, second) = (pair[0], pair.get(1).copied().unwrap_or(false));
            SoftSymbol {
                bits: u8::from(first) << 1 | u8::from(second),
                num_bits: 2,
                llr: [llr(first), llr(second), 0.0],
            }
        })
        .collect()
}

/// What `code`'s decoder returns for `bits` sent clean and followed by
/// enough zero symbols to flush the Viterbi traceback.
fn expected(code: Code, bits: &[bool]) -> Vec<bool> {
    let mut expected = bits.to_vec();
    match code {
        Code::None => {
            expected.resize(bits.len().next_multiple_of(2) + 2 * TRACEBACK, false);
        }
        Code::ViterbiK7 => expected.resize(bits.len() + TAIL, false),
        Code::LdpcTc512 => expected.resize(bits.len().div_ceil(LDPC_BLOCK) * LDPC_BLOCK, false),
    }
    expected
}

/// A soft symbol a constellation makes: one to three bits under any
/// soft values.
fn soft_symbol() -> impl Strategy<Value = SoftSymbol> {
    // Proptest's f32 includes the infinities and NaN.
    (1..=3u8, any::<u8>(), any::<[f32; 3]>()).prop_map(|(num_bits, bits, llr)| SoftSymbol {
        bits: bits & ((1 << num_bits) - 1),
        num_bits,
        llr,
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_clean_channel_decodes_to_the_bits_each_code_sent(
        code in 0..CODES.len(),
        bits in prop::collection::vec(any::<bool>(), 0..=600),
    ) {
        let code = CODES[code];
        let mut sent = code.encode(&bits);
        prop_assert_eq!(sent.len(), code.coded_len(bits.len()));
        sent.resize(sent.len().next_multiple_of(2) + 2 * TRACEBACK, false);
        let mut decoder = code.decoder();
        prop_assert_eq!(decoder.decode(&qpsk(&sent)), expected(code, &bits));
    }

    #[test]
    fn any_soft_symbols_decode_or_wait_for_more(
        code in 0..CODES.len(),
        symbols in prop::collection::vec(soft_symbol(), 0..=300),
    ) {
        let mut decoder = CODES[code].decoder();
        let decoded = decoder.decode(&symbols);
        let bits: usize = symbols.iter().map(|symbol| usize::from(symbol.num_bits)).sum();
        prop_assert!(decoded.len() <= bits);
    }
}
