//! Generates HDLC/AX.25 test vectors as JSON.
//!
//! Usage: cargo run -p testutil --bin gen-hdlc-vectors >
//! testdata/hdlc-vectors.json

use serde::Serialize;

#[derive(Serialize)]
struct TestVector {
    description: String,
    src: String,
    dst: String,
    payload: String,
    ax25_bytes: Vec<u8>,
    hdlc_bytes: Vec<u8>,
}

const FCS: crc::Crc<u16> = crc::Crc::<u16>::new(&crc::CRC_16_IBM_SDLC);

const FLAG: [bool; 8] = [false, true, true, true, true, true, true, false];

fn hdlc_encode(frame: &[u8]) -> Vec<u8> {
    let fcs = FCS.checksum(frame).to_le_bytes();
    let mut sent = FLAG.to_vec();
    let mut ones = 0;
    for octet in frame.iter().chain(&fcs) {
        for position in 0..8 {
            let bit = octet >> position & 1 == 1;
            sent.push(bit);
            ones = if bit { ones + 1 } else { 0 };
            if ones == 5 {
                sent.push(false);
                ones = 0;
            }
        }
    }
    sent.extend(FLAG);
    sent.chunks(8).map(pack_first_bit_highest).collect()
}

fn pack_first_bit_highest(bits: &[bool]) -> u8 {
    bits.iter().enumerate().fold(0, |octet, (index, &bit)| octet | u8::from(bit) << (7 - index))
}

/// Encodes an AX.25 UI command frame with no layer 3 protocol.
fn ax25_ui_command(src: &str, src_ssid: u8, dst: &str, dst_ssid: u8, payload: &[u8]) -> Vec<u8> {
    let src = format!("{}-{src_ssid}", src.trim_end());
    let dst = format!("{}-{dst_ssid}", dst.trim_end());
    testutil::ax25::ui(&src, &dst, payload)
}

fn make_vector(
    desc: &str,
    src: &str,
    src_ssid: u8,
    dst: &str,
    dst_ssid: u8,
    payload: &[u8],
) -> TestVector {
    let ax25 = ax25_ui_command(src, src_ssid, dst, dst_ssid, payload);
    let hdlc = hdlc_encode(&ax25);

    let payload_str: String = payload.iter().map(|&b| b as char).collect();

    TestVector {
        description: desc.to_string(),
        src: src.to_string(),
        dst: dst.to_string(),
        payload: payload_str,
        ax25_bytes: ax25,
        hdlc_bytes: hdlc,
    }
}

fn main() {
    let vectors = vec![
        make_vector("minimal UI frame, short payload", "N0CALL", 0, "CQ    ", 0, b"Hello"),
        make_vector(
            "typical APRS position report",
            "W1AW",
            7,
            "APRS  ",
            0,
            b"!4903.50N/07201.75W-PHG2360",
        ),
        make_vector("empty payload", "AB1CDE", 0, "CD2EFG", 0, b""),
        make_vector(
            "payload with all 0xFF bytes (max bit stuffing)",
            "N0CALL",
            0,
            "N0CALL",
            0,
            &[0xFF; 32],
        ),
        make_vector(
            "payload with all 0x00 bytes (no bit stuffing)",
            "N0CALL",
            0,
            "N0CALL",
            0,
            &[0x00; 32],
        ),
        make_vector("single byte payload", "N0CALL", 0, "N0CALL", 0, b"X"),
        make_vector(
            "payload with flag-like byte 0x7E",
            "N0CALL",
            0,
            "N0CALL",
            0,
            &[b'A', 0x7E, b'B'],
        ),
        make_vector("maximum SSID values", "N0CALL", 15, "N0CALL", 15, b"SSID test"),
        make_vector("longer payload (200 bytes)", "W1AW", 0, "W2BWB ", 0, &[b'A'; 200]),
    ];

    let json = serde_json::to_string_pretty(&vectors).expect("JSON serialization failed");
    println!("{json}");
}
