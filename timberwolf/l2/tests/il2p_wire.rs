// SPDX-License-Identifier: MIT

use twl2::il2p::{Il2pDecoder, Il2pFrame};
use twl2::il2p_encode::il2p_encode;

fn bytes(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn receive(wire: &[u8]) -> (Vec<Il2pFrame>, usize) {
    let mut decoder = Il2pDecoder::new();
    let mut frames = Vec::new();
    let mut errors = 0;
    for byte in wire {
        for bit in (0..8).rev() {
            match decoder.push_bit(byte & (1 << bit) != 0) {
                Ok(Some(frame)) => frames.push(frame),
                Ok(None) => {}
                Err(_) => errors += 1,
            }
        }
    }
    (frames, errors)
}

const S_FRAME: &str = "f15e4826574d57f1d2a8f06af27bad23bdc0";
const UI_FRAME: &str = "f15e486aea9cc20111fc141fda6ef25391bd";
const I_FRAME: &str =
    "f15e4826136d028cfefbe8aa942d6a3443353c699f0c755a38a17fa5dad8f6ea57373db12ab0de44a820d0";

#[test]
#[ignore]
fn published_v06_s_ui_and_i_frames_reconstruct_complete_ax25_packets() {
    for (wire, expected) in [
        (S_FRAME, "968264888aaee4969668908a946f81"),
        (UI_FRAME, "86a24040404060969668908a94ff03f0"),
        (
            I_FRAME,
            "968264888aaee4969668908a9465b8cf303132333435363738",
        ),
    ] {
        let (frames, errors) = receive(&bytes(wire));
        assert_eq!(errors, 0, "{wire}");
        assert_eq!(frames.len(), 1, "{wire}");
        assert_eq!(frames[0].data.as_ref(), bytes(expected));
        assert_eq!(frames[0].rs_corrections, 0);
    }
}

#[test]
#[ignore]
fn each_header_symbol_is_corrected_before_descrambling() {
    for index in 3..18 {
        let mut wire = bytes(UI_FRAME);
        wire[index] ^= 0x5a;
        let (frames, errors) = receive(&wire);
        assert_eq!(errors, 0, "symbol {index}");
        assert_eq!(frames.len(), 1, "symbol {index}");
        assert_eq!(
            frames[0].data.as_ref(),
            bytes("86a24040404060969668908a94ff03f0")
        );
        assert_eq!(frames[0].rs_corrections, 1);
    }
}

#[test]
#[ignore]
fn transparent_transmit_header_matches_independent_polynomial_division() {
    let packet = bytes("86a24040404060969668908a94ff03f0");
    let encoded = il2p_encode(&packet).unwrap();
    assert_eq!(
        &encoded[..18],
        bytes("f15e480f70b36f43984826747de0ff8771f6")
    );
    let (frames, errors) = receive(&encoded);
    assert_eq!(errors, 0);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].data.as_ref(), packet);
    assert_eq!(frames[0].rs_corrections, 0);
}

#[test]
#[ignore]
fn invalid_transparent_headers_reject_and_resume_sync_hunting() {
    for invalid in [
        "f15e480f70b36f439848aebc97381dd3ca89",
        "f15e480e6122baf25ce0ff87b859b7a16b5d",
        "f15e48000000000000000000000000000000",
    ] {
        let mut wire = bytes(invalid);
        wire.extend(bytes(UI_FRAME));
        let (frames, errors) = receive(&wire);
        assert_eq!(errors, 1, "{invalid}");
        assert_eq!(frames.len(), 1, "{invalid}");
        assert_eq!(
            frames[0].data.as_ref(),
            bytes("86a24040404060969668908a94ff03f0")
        );
    }
}
