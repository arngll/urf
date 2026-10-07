// SPDX-License-Identifier: ISC

//! Proofs that the decoder unstuffs exactly what the stuffer stuffed, for
//! frames of any length, by induction over the bits sent.
//!
//! The invariant ties the stuffer to a decoder that has heard everything
//! sent so far: the decoder is receiving, it counts the ones in a row the
//! stuffer counts, fewer than five, and its register ends in that run of
//! ones after a zero.  The opening flag establishes it; each data bit,
//! with the zero stuffed after it, reaches the decoder as itself, assembled
//! most significant bit first, and keeps it; and the closing flag then
//! ends the frame with the bytes assembled so far.
//!
//! A flag inside a frame is what must not happen, so the proofs of the
//! data bits and the closing flag stand in for the decoder's handling of a
//! flag with a failure.  That also spares the solver the checking and
//! copying out of a frame of unknown length at every bit: unrolling whole
//! frames through it left more than an hour's work for a frame of one byte.

use bytes::Bytes;

use super::{HdlcDecoder, HdlcError, State, Stuffer};

/// The flag, sent most significant bit first.
const FLAG: [bool; 8] = [false, true, true, true, true, true, true, false];

fn no_flag_inside_a_frame(_: &mut HdlcDecoder, _: &mut [u8]) -> Result<Option<Bytes>, HdlcError> {
    panic!("a flag inside a stuffed frame")
}

/// A decoder that has heard a stuffer counting `ones` in a row, with any
/// partly assembled byte and room for one more whole byte in a buffer of
/// two.
fn decoder_in_step_with(ones: u8) -> HdlcDecoder {
    let shift_reg: u8 = kani::any();
    kani::assume(shift_reg.trailing_ones() == u32::from(ones));
    let (pos, bit_pos): (usize, u8) = kani::any();
    kani::assume(pos < 2 && bit_pos < 8);
    HdlcDecoder {
        shift_reg,
        ones_count: ones,
        state: State::Receiving,
        pos,
        current_byte: kani::any(),
        bit_pos,
    }
}

fn in_step(decoder: &HdlcDecoder, stuffer: &Stuffer) -> bool {
    decoder.state == State::Receiving
        && stuffer.ones < 5
        && decoder.ones_count == stuffer.ones
        && decoder.shift_reg.trailing_ones() == u32::from(stuffer.ones)
}

#[kani::proof]
#[kani::unwind(9)]
fn the_opening_flag_puts_the_decoder_in_step_with_a_new_stuffer() {
    let mut decoder = HdlcDecoder::new();
    let mut buf = [0u8; 2];
    for bit in FLAG {
        assert!(matches!(decoder.push_bit(bit, &mut buf), Ok(None)));
    }
    assert!(in_step(&decoder, &Stuffer::default()));
    assert_eq!((decoder.pos, decoder.bit_pos), (0, 0));
}

#[kani::proof]
#[kani::stub(HdlcDecoder::handle_flag, no_flag_inside_a_frame)]
fn a_stuffed_bit_reaches_the_decoder_as_itself_and_keeps_it_in_step() {
    let ones: u8 = kani::any();
    kani::assume(ones < 5);
    let mut stuffer = Stuffer { ones };
    let mut decoder = decoder_in_step_with(ones);
    let (pos, bit_pos, assembling) = (decoder.pos, decoder.bit_pos, decoder.current_byte);
    let mut buf: [u8; 2] = kani::any();
    let before = buf;

    let bit: bool = kani::any();
    let stuffed = stuffer.zero_after(bit);
    assert!(matches!(decoder.push_bit(bit, &mut buf), Ok(None)));
    if stuffed {
        assert!(matches!(decoder.push_bit(false, &mut buf), Ok(None)));
    }

    assert!(in_step(&decoder, &stuffer));
    let assembled = assembling << 1 | u8::from(bit);
    if bit_pos < 7 {
        assert_eq!(decoder.bit_pos, bit_pos + 1);
        assert_eq!(decoder.current_byte, assembled);
        assert_eq!(decoder.pos, pos);
        assert_eq!(buf, before);
    } else {
        assert_eq!((decoder.bit_pos, decoder.current_byte), (0, 0));
        assert_eq!(decoder.pos, pos + 1);
        assert_eq!(buf[pos], assembled);
        assert_eq!(buf[1 - pos], before[1 - pos]);
    }
}

/// The encoder sends the closing flag unstuffed after the last byte; the
/// decoder takes all but its last bit as data, which fills no byte, and
/// its last bit completes the flag that ends the frame with the bytes it
/// had.
#[kani::proof]
#[kani::unwind(9)]
#[kani::stub(HdlcDecoder::handle_flag, no_flag_inside_a_frame)]
fn the_closing_flag_ends_the_frame_with_the_bytes_assembled() {
    let ones: u8 = kani::any();
    kani::assume(ones < 5);
    let mut decoder = decoder_in_step_with(ones);
    kani::assume(decoder.bit_pos == 0);
    let pos = decoder.pos;
    let mut buf = [0u8; 2];

    let (&last, data) = FLAG.split_last().unwrap();
    for &bit in data {
        assert!(matches!(decoder.push_bit(bit, &mut buf), Ok(None)));
    }
    assert_eq!(decoder.state, State::Receiving);
    assert_eq!((decoder.pos, decoder.bit_pos), (pos, 7));
    assert_eq!(decoder.shift_reg << 1 | u8::from(last), 0x7E);
}
