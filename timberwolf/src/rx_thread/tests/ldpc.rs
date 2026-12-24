// SPDX-License-Identifier: ISC

use super::*;
use twmodem::fec::ldpc::{self, LDPCCode};
use twmodem::psk::{Mode, tx::Tx};

const FRAME: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0LDPC frames span information blocks and audio chunks.";

fn signal(mode: Mode, rate: f32) -> Vec<f32> {
    let encoded =
        twmodem::framing::encode(FRAME, config::Framing::Hdlc, config::FecLevelBit::Clear).unwrap();
    let bytes: Vec<u8> = std::iter::repeat_n(0x7e, 128)
        .chain(encoded)
        .chain(std::iter::repeat_n(0x7e, 32))
        .collect();
    let marker = [0x03, 0x47, 0x76, 0xc7, 0x27, 0x28, 0x95, 0xb0];
    let mut wire = Vec::new();
    for chunk in bytes.chunks(32) {
        let mut block = [0; 32];
        block[..chunk.len()].copy_from_slice(chunk);
        wire.extend(marker);
        wire.extend(ldpc::encode(LDPCCode::TC512, &block));
    }
    wire.extend([0; 8]);
    let bits: Vec<bool> = twl2::bits::msb_first(&wire).collect();
    let mut tx = Tx::new(rate, 48000.0, 0.25, 65, twmodem::psk::coding::Code::None).mode(mode);
    tx.modulate(&bits).iter().flat_map(|iq| [iq.re, iq.im]).collect()
}

fn receive(mode: Mode, rate: f32, chunk: usize) -> Vec<Vec<u8>> {
    let psk = config::PskConfig {
        symbol_rate: rate,
        rrc_alpha: 0.25,
        fec: twmodem::psk::coding::Code::LdpcTc512,
        baseband: twaudio::iq_adapter::IqMode::Direct,
    };
    let modulation = match mode {
        Mode::Qpsk => config::ModulationConfig::Qpsk(psk),
        Mode::Oqpsk => config::ModulationConfig::Oqpsk(psk),
        Mode::Bpsk => panic!("the daemon configures no BPSK channel"),
    };
    received(&modulation, &[config::Framing::Hdlc], &signal(mode, rate), chunk)
        .into_iter()
        .map(|frame| frame.payload.to_vec())
        .collect()
}

#[test]
fn configured_ldpc_recovers_the_exact_frame_across_blocks() {
    for mode in [Mode::Qpsk, Mode::Oqpsk] {
        for rate in [1600.0, 16000.0] {
            assert_eq!(
                receive(mode, rate, 1024),
                vec![FRAME.to_vec()],
                "mode={mode:?}, rate={rate}"
            );
        }
    }
}

#[test]
fn configured_ldpc_recovers_with_single_iq_sample_chunks() {
    for mode in [Mode::Qpsk, Mode::Oqpsk] {
        assert_eq!(receive(mode, 16000.0, 2), vec![FRAME.to_vec()], "mode={mode:?}");
    }
}
