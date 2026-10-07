// SPDX-License-Identifier: ISC

//! Proofs that gf256's table arithmetic is GF(2^8) under the primitive
//! polynomial 0x11d the codes are defined over, computed here one bit at a
//! time, and that the syndromes of the IL2P (fcr 0) and FX.25 (fcr 1) codes
//! evaluate a block at the generator's roots, so vanish on its multiples.
//! The proofs take blocks shortened, as FX.25 and IL2P shorten them, to a
//! few symbols: the zeros that fill a block out to 255 come first, so they
//! leave its syndromes unchanged.  Each takes one symbol at a time, and the
//! distributive law sums them: SAT solvers cannot afford the equivalence of
//! whole polynomial evaluations, but a function of one symbol is small.

use gf256::gf::gf256;

use super::RsCodec;

/// x^8 + x^4 + x^3 + x^2 + 1 less its x^8 term.
const REDUCTION: u8 = 0x1d;

/// The product of `a` and `b` as polynomials over GF(2), reduced modulo
/// the primitive polynomial as each partial product is shifted.
fn product(a: u8, b: u8) -> u8 {
    let mut shifted = a;
    let mut product = 0;
    for bit in 0..8 {
        if b >> bit & 1 == 1 {
            product ^= shifted;
        }
        shifted = shifted << 1 ^ if shifted & 0x80 != 0 { REDUCTION } else { 0 };
    }
    product
}

/// `base` to the power `exponent`, squaring and multiplying with
/// [`product`].
fn power(base: u8, exponent: u8) -> u8 {
    let mut square = base;
    let mut result = 1;
    for bit in 0..8 {
        if exponent >> bit & 1 == 1 {
            result = product(result, square);
        }
        square = product(square, square);
    }
    result
}

#[kani::proof]
#[kani::unwind(9)]
fn multiplying_is_carry_less_multiplication_modulo_the_primitive_polynomial() {
    let (a, b): (u8, u8) = kani::any();
    assert_eq!(u8::from(gf256::new(a) * gf256::new(b)), product(a, b));
}

#[kani::proof]
#[kani::unwind(9)]
fn dividing_by_a_nonzero_element_undoes_multiplying_by_it() {
    let (a, b): (u8, u8) = kani::any();
    kani::assume(b != 0);
    assert_eq!(product(u8::from(gf256::new(a) / gf256::new(b)), b), a);
}

#[kani::proof]
#[kani::unwind(9)]
fn a_power_is_repeated_multiplication() {
    let (base, exponent): (u8, u8) = kani::any();
    assert_eq!(
        u8::from(gf256::new(base).pow(exponent)),
        power(base, exponent)
    );
}

/// The decoder names error positions by powers of the generator, so they
/// are distinct only if the generator has order 255: it is primitive.
#[kani::proof]
#[kani::unwind(9)]
fn the_generator_is_primitive() {
    let exponent: u8 = kani::any();
    assert_eq!(u8::from(gf256::GENERATOR), 2);
    assert_eq!(power(2, exponent) == 1, exponent == 0 || exponent == 255);
}

/// Addition is exclusive or, and multiplication is [`product`], so this
/// makes it linear over GF(2): a block's syndromes are the sums of those of
/// its symbols alone, which the proofs below take one at a time.
#[kani::proof]
#[kani::unwind(9)]
fn multiplication_distributes_over_addition() {
    let (a, b, c): (u8, u8, u8) = kani::any();
    assert_eq!(product(a ^ b, c), product(a, c) ^ product(b, c));
}

/// Symbols in a shortened block.
const SHORT: usize = 8;

/// The generator's i-th root, alpha^(fcr+i).
fn root(fcr: u8, i: usize) -> gf256 {
    gf256::GENERATOR.pow(fcr + i as u8)
}

/// Syndrome i of a block shortened to eight symbols, all zero but the
/// symbol e at index p, is e times the i-th root to the power 7 - p: the
/// symbol's term of the block's polynomial at that root.
fn a_lone_symbol_has_the_syndromes_of_its_place(nroots: usize, fcr: u8) {
    let rs = RsCodec::new(nroots, fcr, 1);
    let (place, symbol): (usize, u8) = kani::any();
    kani::assume(place < SHORT);
    let mut block = [0; SHORT];
    block[place] = symbol;
    for (i, syndrome) in rs.syndromes(&block).into_iter().enumerate() {
        let degree = (SHORT - 1 - place) as u8;
        assert_eq!(syndrome, gf256::new(symbol) * root(fcr, i).pow(degree));
    }
}

/// The generator itself has no syndrome: its roots are where the
/// syndromes look.  With the distributive law and the syndromes of a lone
/// symbol, so has every multiple of it: every codeword.
fn the_generator_has_no_syndrome(nroots: usize, fcr: u8) {
    let rs = RsCodec::new(nroots, fcr, 1);
    // genpoly[0] is the constant term; a block holds the highest first.
    let generator: Vec<u8> = rs.genpoly.iter().rev().map(|&g| u8::from(g)).collect();
    assert!(rs.syndromes(&generator).iter().all(|&s| s == gf256::new(0)));
}

/// The IL2P header block: two check symbols, fcr 0.
#[kani::proof]
#[kani::unwind(20)]
fn a_lone_il2p_header_symbol_has_the_syndromes_of_its_place() {
    a_lone_symbol_has_the_syndromes_of_its_place(2, 0);
}

/// IL2P payload blocks: sixteen check symbols, fcr 0.
#[kani::proof]
#[kani::unwind(20)]
fn a_lone_il2p_payload_symbol_has_the_syndromes_of_its_place() {
    a_lone_symbol_has_the_syndromes_of_its_place(16, 0);
}

/// FX.25's shortest parity: sixteen check symbols, fcr 1.
#[kani::proof]
#[kani::unwind(20)]
fn a_lone_fx25_symbol_has_the_syndromes_of_its_place() {
    a_lone_symbol_has_the_syndromes_of_its_place(16, 1);
}

#[kani::proof]
#[kani::unwind(18)]
fn the_il2p_header_generator_has_no_syndrome() {
    the_generator_has_no_syndrome(2, 0);
}

#[kani::proof]
#[kani::unwind(18)]
fn the_il2p_payload_generator_has_no_syndrome() {
    the_generator_has_no_syndrome(16, 0);
}

#[kani::proof]
#[kani::unwind(18)]
fn the_fx25_generator_has_no_syndrome() {
    the_generator_has_no_syndrome(16, 1);
}
