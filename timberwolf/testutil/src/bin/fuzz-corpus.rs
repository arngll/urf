// SPDX-License-Identifier: ISC

//! Writes the seed corpus of every fuzz target: one valid instance of
//! what each decoder reads, encoded by timberwolf's own encoders, in the
//! byte layout its target reads.
//!
//!     cargo run -p testutil --bin fuzz-corpus -- fuzz/corpus
//!
//! Design: [Fuzz gate](/docs/timberwolf/design/fuzz-gate.md)

use std::fs;
use std::path::Path;

use twl2::fcs::crc16_hdlc;
use twl2::fx25::TAGS;
use twl2::fx25_encode::{fx25_encode, select_tag};
use twl2::hdlc_encode::hdlc_encode;
use twl2::ieee802154::Ieee802154Encoder;
use twl2::il2p::TrailingCrc;
use twl2::il2p_encode::il2p_encode;
use twmodem::channel::{Modulation, Signal, Tx};
use twmodem::fec::ldpc::{self, LDPCCode};
use twmodem::fec::turbo::{bits_to_llr, turbo_encode};
use twmodem::framing::{self, Framing};
use twmodem::psk::Mode;
use twmodem::psk::coding::Code;
use twmodem::psk::dsss::spread_byte;
use twmodem::psk::viterbi::ConvEncoder;

/// An AX.25 UI frame from N0CALL to CQ carrying "Hello", without FCS:
/// the first frame of testdata/hdlc-vectors.json.
const FRAME: [u8; 21] = [
    134, 162, 64, 64, 64, 64, 224, 156, 96, 134, 130, 152, 152, 97, 3, 240, 72, 101, 108, 108, 111,
];

/// Samples a demodulator's seed holds: the start of a burst.
const SEED_SAMPLES: usize = 4000;

/// Bits packed least significant first, as the targets unpack them.
fn packed(bits: &[bool]) -> Vec<u8> {
    bits.chunks(8)
        .map(|octet| {
            octet
                .iter()
                .enumerate()
                .fold(0, |byte, (i, &bit)| byte | (u8::from(bit) << i))
        })
        .collect()
}

/// f32s as the targets read them, little-endian.
fn floats(values: impl IntoIterator<Item = f32>) -> Vec<u8> {
    values.into_iter().flat_map(f32::to_le_bytes).collect()
}

fn soft(bit: bool) -> f32 {
    if bit { 1.0 } else { -1.0 }
}

/// One keying of FRAME: preamble, frame and tail.
fn burst(framing: Framing, modulation: Modulation) -> Result<Vec<bool>, String> {
    Ok(framing::burst(
        &framing::preamble(framing, modulation, None),
        &[framing::frame(&FRAME, framing)?],
        &framing::tail(framing, modulation, None),
    ))
}

/// The start of FRAME's burst on `modulation`, as f32 samples; complex
/// samples are I then Q.
fn modulated(modulation: Modulation, framing: Framing) -> Result<Vec<u8>, String> {
    let bits = burst(framing, modulation)?;
    let samples: Vec<f32> = match Tx::new(modulation, 48000.0).burst(&bits, framing) {
        Signal::Real(samples) => samples,
        Signal::Iq(samples) => samples.iter().flat_map(|s| [s.re, s.im]).collect(),
    };
    Ok(floats(samples.into_iter().take(SEED_SAMPLES)))
}

fn hdlc_bytes() -> Result<Vec<u8>, String> {
    let mut buf = [0u8; 256];
    let len = hdlc_encode(&FRAME, &mut buf).map_err(|e| e.to_string())?;
    Ok(buf[..len].to_vec())
}

/// The FX.25 block of FRAME, tag stripped, behind its tag's selector.
fn rs_fx25() -> Result<Vec<u8>, String> {
    let hdlc = hdlc_bytes()?;
    let tag = select_tag(hdlc.len()).ok_or("no FX.25 tag fits")?;
    let index = TAGS
        .iter()
        .position(|t| t.tag_num == tag.tag_num)
        .ok_or("tag not in TAGS")?;
    let block = fx25_encode(&hdlc).map_err(|e| e.to_string())?;
    Ok([
        vec![u8::try_from(2 * index).map_err(|e| e.to_string())?, 0],
        block[8..].to_vec(),
    ]
    .concat())
}

/// The IL2P header block of FRAME, 15 bytes, behind the selector of
/// IL2P's two-root code and the length byte that makes 15.
fn rs_il2p() -> Result<Vec<u8>, String> {
    let wire = il2p_encode(&FRAME, TrailingCrc::Absent).map_err(|e| e.to_string())?;
    Ok([vec![1, 12], wire[3..18].to_vec()].concat())
}

/// FRAME with its FCS and one bit flipped, then a magnitude a bit, the
/// flipped one weakest.
fn chase() -> Vec<u8> {
    let mut frame = FRAME.to_vec();
    frame.extend(crc16_hdlc(&FRAME).to_le_bytes());
    frame[4] ^= 0x10;
    let magnitudes = (0..frame.len() * 8).map(|bit| if bit == 4 * 8 + 3 { 0.1 } else { 1.0 });
    [vec![frame.len() as u8], frame, floats(magnitudes)].concat()
}

fn viterbi() -> Vec<u8> {
    let mut encoder = ConvEncoder::new();
    let mut bits = framing::frame(&FRAME, Framing::Hdlc).unwrap_or_default();
    bits.extend([false; 6]);
    floats(
        encoder
            .encode(&bits)
            .into_iter()
            .flat_map(|(a, b)| [soft(a), soft(b)]),
    )
}

/// A TC512 codeword for the bit-flipping decoder, and a TC128 codeword
/// as f32 LLRs for belief propagation.
fn ldpc() -> [Vec<u8>; 2] {
    let codeword = |code: LDPCCode| {
        let data: Vec<u8> = FRAME.iter().copied().cycle().take(code.k() / 8).collect();
        ldpc::encode(code, &data)
    };
    let tc128: Vec<bool> = codeword(LDPCCode::TC128)
        .iter()
        .flat_map(|&byte| (0..8).rev().map(move |bit| (byte >> bit) & 1 == 1))
        .collect();
    [
        [vec![2], codeword(LDPCCode::TC512)].concat(),
        [vec![0], floats(tc128.into_iter().map(soft))].concat(),
    ]
}

fn turbo() -> Vec<u8> {
    let bits: Vec<bool> = unpacked(&FRAME[..16]);
    let encoded = turbo_encode(&bits);
    let header = vec![
        encoded.systematic.len() as u8,
        encoded.parity1.len() as u8,
        6,
    ];
    let llrs = [
        bits_to_llr(&encoded.systematic),
        bits_to_llr(&encoded.parity1),
        bits_to_llr(&encoded.parity2),
    ]
    .concat();
    [header, floats(llrs)].concat()
}

/// The bits of `bytes`, least significant first.
fn unpacked(bytes: &[u8]) -> Vec<bool> {
    bytes
        .iter()
        .flat_map(|&byte| (0..8).map(move |bit| (byte >> bit) & 1 == 1))
        .collect()
}

fn ieee802154() -> Result<Vec<u8>, String> {
    let mut buf = [0u8; 256];
    let len = Ieee802154Encoder::encode(&FRAME, &mut buf).map_err(|e| e.to_string())?;
    Ok(buf[..len].to_vec())
}

fn dsss() -> Result<Vec<u8>, String> {
    let chips = ieee802154()?
        .into_iter()
        .flat_map(spread_byte)
        .map(soft)
        .collect::<Vec<_>>();
    Ok(floats(chips))
}

/// A seed: its target, its file name and its bytes.
type Seed = (&'static str, &'static str, Vec<u8>);

/// FRAME's bits as `framing` sends it, packed as the targets unpack them.
fn framed(framing: Framing) -> Result<Vec<u8>, String> {
    Ok(packed(&framing::frame(&FRAME, framing)?))
}

/// The seeds of the targets that decode frames and codewords.
fn frame_seeds() -> Result<Vec<Seed>, String> {
    let [bit_flipping, belief] = ldpc();
    Ok(vec![
        ("hdlc", "frame", framed(Framing::Hdlc)?),
        ("fx25", "frame", framed(Framing::Fx25)?),
        ("il2p", "frame", framed(Framing::Il2p(TrailingCrc::Absent))?),
        (
            "il2p",
            "frame-crc",
            framed(Framing::Il2p(TrailingCrc::Present))?,
        ),
        ("rs", "fx25", rs_fx25()?),
        ("rs", "il2p-header", rs_il2p()?),
        ("ieee802154", "frame", ieee802154()?),
        ("chase", "frame", chase()),
        ("viterbi", "frame", viterbi()),
        ("ldpc", "tc512", bit_flipping),
        ("ldpc", "tc128-llr", belief),
        ("turbo", "frame", turbo()),
        ("dsss", "frame", dsss()?),
    ])
}

/// The seeds of the demodulators, the transmitter and the configuration.
fn signal_seeds() -> Result<Vec<Seed>, String> {
    let psk = Modulation::Psk {
        mode: Mode::Qpsk,
        symbol_rate: 1600.0,
        rrc_alpha: 0.25,
        coding: Code::None,
    };
    let burst = |modulation| modulated(modulation, Framing::Hdlc).map(|s| [vec![0], s].concat());
    Ok(vec![
        ("afsk", "burst", burst(Modulation::Afsk1200)?),
        ("g3ruh", "burst", burst(Modulation::G3ruh9600)?),
        ("psk", "burst", burst(psk)?),
        ("transmit", "frame", [vec![0], FRAME.to_vec()].concat()),
        (
            "config",
            "example",
            include_bytes!("../../../example.kdl").to_vec(),
        ),
    ])
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::args()
        .nth(1)
        .ok_or("usage: fuzz-corpus DIRECTORY")?;
    for (target, name, seed) in [frame_seeds()?, signal_seeds()?].concat() {
        let directory = Path::new(&root).join(target);
        fs::create_dir_all(&directory)?;
        fs::write(directory.join(name), seed)?;
    }
    Ok(())
}
