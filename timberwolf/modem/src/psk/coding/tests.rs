// SPDX-License-Identifier: ISC

//! The PSK channel codes as theorems: each decoder returns what its
//! code took from a clean QPSK channel, and decides on any soft symbols
//! the constellations make without panicking.

use proptest::prelude::*;

use super::{Code, Decided, Fit, SoftSymbol};
use crate::psk::viterbi::TAIL;

/// The Viterbi stream's traceback: the symbols it holds before it
/// decides the first bit.
const TRACEBACK: usize = 35;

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

/// `bits` K=7-coded, with every `every`-th coded bit contradicted at full
/// confidence: no codeword, though the decoder still finds `bits`.
fn contradicted(bits: &[bool], every: usize) -> Vec<SoftSymbol> {
    let mut sent = Code::ViterbiK7.encode(bits);
    sent.iter_mut().step_by(every).for_each(|bit| *bit = !*bit);
    qpsk(&sent)
}

fn bits() -> Vec<bool> {
    (0..600).map(|n| (n * 7 + 3) % 11 < 5).collect()
}

#[test]
fn a_k7_path_agrees_with_a_codeword_stream() {
    let decided = Code::ViterbiK7.decoder().decide(&qpsk(&Code::ViterbiK7.encode(&bits())));
    assert!(decided.iter().all(|decided| decided.fit == Fit::Agrees));
}

#[test]
fn a_k7_path_decodes_a_stream_contradicting_one_coded_bit_in_eight_but_does_not_agree_with_it() {
    let decided: Vec<Decided> = Code::ViterbiK7.decoder().decide(&contradicted(&bits(), 8));
    assert_eq!(
        decided.iter().map(|decided| decided.value).collect::<Vec<_>>(),
        bits()[..decided.len()]
    );
    assert!(decided[decided.len() / 2..].iter().all(|decided| decided.fit == Fit::Disagrees));
}

#[test]
fn the_uncoded_and_ldpc_paths_always_agree() {
    for code in [Code::None, Code::LdpcTc512] {
        let sent = code.encode(&bits());
        assert!(
            code.decoder().decide(&qpsk(&sent)).iter().all(|decided| decided.fit == Fit::Agrees)
        );
    }
}

#[test]
fn a_k7_path_fits_a_codeword_stream_contradicting_one_coded_bit_in_fourteen_as_noise_does() {
    let decided: Vec<Decided> = Code::ViterbiK7.decoder().decide(&contradicted(&bits(), 14));
    assert!(decided[decided.len() / 2..].iter().all(|decided| decided.fit == Fit::AsNoise));
}

fn gaussian(rng: &mut proptest::test_runner::TestRng) -> f32 {
    let uniform = |rng: &mut proptest::test_runner::TestRng| {
        (rng.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    };
    let (radius, angle) = (uniform(rng).max(f64::MIN_POSITIVE), uniform(rng));
    ((-2.0 * radius.ln()).sqrt() * (std::f64::consts::TAU * angle).cos()) as f32
}

#[test]
fn a_k7_path_fits_random_symbols_as_noise_does_or_worse_and_never_as_a_codeword_does() {
    let mut rng = proptest::test_runner::TestRng::deterministic_rng(
        proptest::test_runner::RngAlgorithm::ChaCha,
    );
    let symbols: Vec<SoftSymbol> = (0..20_000)
        .map(|_| SoftSymbol {
            bits: 0,
            num_bits: 2,
            llr: [gaussian(&mut rng), gaussian(&mut rng), 0.0],
        })
        .collect();
    let fits: Vec<Fit> =
        Code::ViterbiK7.decoder().decide(&symbols).iter().map(|decided| decided.fit).collect();
    assert_eq!(
        [Fit::Disagrees, Fit::AsNoise, Fit::Agrees].map(|fit| fits.contains(&fit)),
        [true, true, false]
    );
}

#[test]
fn each_code_is_named_as_the_configuration_spells_it() {
    assert_eq!(CODES.map(|code| code.to_string()), ["none", "viterbi-k7", "ldpc-tc512"]);
}

#[test]
fn each_code_parses_from_its_name_and_nothing_else_parses() {
    assert_eq!("none".parse(), Ok(Code::None));
    assert_eq!("viterbi-k7".parse(), Ok(Code::ViterbiK7));
    assert_eq!("ldpc-tc512".parse(), Ok(Code::LdpcTc512));
    assert!("ViterbiK7".parse::<Code>().is_err());
    assert!("".parse::<Code>().is_err());
}
