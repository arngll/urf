// SPDX-License-Identifier: ISC

use twl2::fx25::{Fx25Decoder, Fx25Error};
use twl2::fx25_encode::select_tag;
use twl2::hdlc_encode::hdlc_encode;
use twl2::rs::RsCodec;

const HDLC: &[u8] = &[
    126, 97, 69, 2, 2, 2, 2, 7, 57, 6, 97, 65, 25, 25, 134, 192, 15, 18, 166, 54, 54, 246, 76, 6,
    126,
];
const PAYLOAD: &[u8] = b"\x86\xa2\x40\x40\x40\x40\xe0\x9c\x60\x86\x82\x98\x98\x61\x03\xf0Hello";

fn envelope(hdlc: &[u8]) -> Vec<u8> {
    let mut data = vec![0; 64];
    for (out, byte) in data.iter_mut().zip(hdlc) {
        *out = byte.reverse_bits();
    }
    let mut wire = 0xc7dc0508f3d9b09eu64.to_le_bytes().to_vec();
    wire.extend_from_slice(&data);
    wire.extend(RsCodec::fx25(16).encode(&data));
    wire
}

fn receive(wire: &[u8]) -> Result<Vec<Vec<u8>>, Fx25Error> {
    let mut decoder = Fx25Decoder::new();
    let mut frames = Vec::new();
    for byte in wire {
        for bit in 0..8 {
            if let Some(frame) = decoder.push_bit(byte & (1 << bit) != 0)? {
                assert_eq!(frame.rs_corrections, 0);
                frames.push(frame.data.to_vec());
            }
        }
    }
    Ok(frames)
}

#[test]
fn corrected_block_yields_only_the_validated_payload() {
    assert_eq!(receive(&envelope(HDLC)).unwrap(), vec![PAYLOAD.to_vec()]);
}

#[test]
fn valid_rs_does_not_admit_an_invalid_inner_fcs() {
    let mut invalid = HDLC.to_vec();
    invalid[22] ^= 1;
    assert!(matches!(receive(&envelope(&invalid)), Err(Fx25Error::NoFrameFound)));
}

#[test]
fn closing_flag_can_cross_radio_octets() {
    let hdlc =
        [126, 97, 17, 38, 81, 49, 113, 7, 65, 33, 70, 97, 17, 81, 134, 192, 15, 128, 50, 191, 0];
    assert_eq!(
        receive(&envelope(&hdlc)).unwrap(),
        vec![b"\x86\x88\x64\x8a\x8c\x8e\xe0\x82\x84\x62\x86\x88\x8a\x61\x03\xf0".to_vec()]
    );
}

#[test]
fn encoder_packs_hdlc_for_lsb_first_radio_octets() {
    let wire = twl2::fx25_encode::fx25_encode(HDLC).unwrap();
    assert_eq!(&wire[..8], &[0xee, 0x60, 0x96, 0x36, 0xb4, 0x6e, 0x05, 0x8f]);
    assert_eq!(
        &wire[8..33],
        &[
            0x7e, 0x86, 0xa2, 0x40, 0x40, 0x40, 0x40, 0xe0, 0x9c, 0x60, 0x86, 0x82, 0x98, 0x98,
            0x61, 0x03, 0xf0, 0x48, 0x65, 0x6c, 0x6c, 0x6f, 0x32, 0x60, 0x7e
        ]
    );
    assert_eq!(receive(&wire).unwrap(), vec![PAYLOAD.to_vec()]);
}

#[test]
fn a_correction_into_the_zero_fill_fails_the_block() {
    let mut unit = [0; 239];
    unit[238] = 1;
    let generator = [&[1][..], &RsCodec::fx25(16).encode(&unit)].concat();
    let mut wire = envelope(HDLC);
    for (byte, coefficient) in wire[8 + 55..8 + 64].iter_mut().zip(&generator) {
        *byte ^= coefficient;
    }
    assert!(matches!(receive(&wire), Err(Fx25Error::RsDecodeFailed)));
}

#[test]
fn a_frame_of_195_octets_fits_a_block_however_much_it_is_stuffed_and_one_of_196_may_not() {
    let hdlc_octets = |frame: &[u8]| hdlc_encode(frame, &mut [0; 512]).unwrap();
    let longest = hdlc_octets(&[0xff; 195]);
    assert_eq!(longest, 238);
    assert_eq!(select_tag(longest).map(|tag| tag.k_radio), Some(239));
    let too_long = hdlc_octets(&[0xff; 196]);
    assert_eq!(too_long, 240);
    assert!(select_tag(too_long).is_none());
}
