//! Dump raw bits from G3RUH demod, showing flag positions and byte assembly.
//!
//! This helps debug why flags are found but frames aren't decoding.

use std::env;
use std::path::Path;

use hound::WavReader;
use twl2::fcs::check_hdlc_fcs;
use twmodem::g3ruh::G3ruh9600Demod;
use twmodem::g3ruh::descrambler::G3ruhDescrambler;
use twmodem::nrzi::NrziDecoder;

const CHUNK_SIZE: usize = 1024;

fn main() {
    let path_str = env::args().nth(1).expect("usage: g3ruh-bitdump <wav-file>");
    let path = Path::new(&path_str);

    let reader = WavReader::open(path).expect("open wav");
    let spec = reader.spec();
    let sample_rate = spec.sample_rate as f32;
    let channels = spec.channels as usize;

    let samples: Vec<f32> = reader
        .into_samples::<i16>()
        .enumerate()
        .filter_map(|(i, s)| {
            if i % channels == 0 {
                Some(s.unwrap() as f32 / 32768.0)
            } else {
                None
            }
        })
        .collect();

    let mut demod = G3ruh9600Demod::new(sample_rate);
    let mut nrzi = NrziDecoder::new();
    let mut descrambler = G3ruhDescrambler::new();
    let mut all_bits: Vec<bool> = Vec::new();
    for chunk in samples.chunks(CHUNK_SIZE) {
        for sym in demod.process(chunk) {
            let nrzi_bit = nrzi.decode(sym);
            let bit = descrambler.descramble_bit(nrzi_bit);
            all_bits.push(bit);
        }
    }

    // Find flag positions in the bit stream.
    let mut shift_reg: u8 = 0;
    let mut flag_positions: Vec<usize> = Vec::new();
    for (i, &bit) in all_bits.iter().enumerate() {
        shift_reg = (shift_reg << 1) | u8::from(bit);
        if shift_reg == 0x7E {
            flag_positions.push(i);
        }
    }

    println!("Total bits: {}", all_bits.len());
    println!("Flags found at bit positions: {flag_positions:?}");
    println!();

    // For each pair of consecutive flags, extract and analyze the data between.
    for window in flag_positions.windows(2) {
        let start = window[0] + 1; // bit after the flag ends
        let end = window[1] - 7; // 8 bits before the next flag starts
        if end <= start || end - start < 8 {
            println!(
                "Gap {start}..{end}: too short ({} bits)",
                end as isize - start as isize
            );
            continue;
        }

        let data_bits = &all_bits[start..end];
        let num_data_bits = data_bits.len();
        println!("Gap {start}..{end}: {num_data_bits} data bits");

        // Remove bit stuffing (zero after 5 ones).
        let mut destuffed = Vec::new();
        let mut ones_count = 0u8;
        let mut abort = false;
        for &bit in data_bits {
            if bit {
                ones_count += 1;
                if ones_count >= 7 {
                    abort = true;
                    break;
                }
                destuffed.push(bit);
            } else if ones_count == 5 {
                // Stuffed zero — discard.
                ones_count = 0;
            } else {
                ones_count = 0;
                destuffed.push(bit);
            }
        }

        if abort {
            println!("  ABORT (7+ consecutive ones)");
            println!();
            continue;
        }

        println!(
            "  After destuffing: {} bits ({} bytes + {} remainder)",
            destuffed.len(),
            destuffed.len() / 8,
            destuffed.len() % 8
        );

        if destuffed.len() % 8 != 0 {
            println!("  WARNING: not byte-aligned after destuffing");
        }

        // Assemble bytes MSB-first (how our HDLC decoder does it).
        let msb_bytes: Vec<u8> = destuffed
            .chunks(8)
            .filter(|c| c.len() == 8)
            .map(|bits| {
                let mut byte = 0u8;
                for &b in bits {
                    byte = (byte << 1) | u8::from(b);
                }
                byte
            })
            .collect();

        // Bit-reverse each byte (what our HDLC decoder does after assembly).
        let msb_reversed: Vec<u8> = msb_bytes.iter().map(|&b| b.reverse_bits()).collect();

        // Assemble bytes LSB-first (actual AX.25 wire order).
        let lsb_bytes: Vec<u8> = destuffed
            .chunks(8)
            .filter(|c| c.len() == 8)
            .map(|bits| {
                let mut byte = 0u8;
                for (j, &b) in bits.iter().enumerate() {
                    byte |= u8::from(b) << j;
                }
                byte
            })
            .collect();

        println!(
            "  MSB-first bytes:    {:02X?}",
            &msb_bytes[..msb_bytes.len().min(20)]
        );
        println!(
            "  MSB-first reversed: {:02X?}",
            &msb_reversed[..msb_reversed.len().min(20)]
        );
        println!(
            "  LSB-first bytes:    {:02X?}",
            &lsb_bytes[..lsb_bytes.len().min(20)]
        );

        // Check FCS on each interpretation.
        if msb_reversed.len() >= 17 {
            let fcs_ok = check_hdlc_fcs(&msb_reversed);
            println!(
                "  FCS (MSB→reverse): {}",
                if fcs_ok { "PASS" } else { "FAIL" }
            );
        }
        if lsb_bytes.len() >= 17 {
            let fcs_ok = check_hdlc_fcs(&lsb_bytes);
            println!(
                "  FCS (LSB-first):   {}",
                if fcs_ok { "PASS" } else { "FAIL" }
            );
        }

        // Try shifting by 1-7 bits to find alignment.
        for shift in 1..8u8 {
            let shifted = &destuffed[shift as usize..];
            let bytes: Vec<u8> = shifted
                .chunks(8)
                .filter(|c| c.len() == 8)
                .map(|bits| {
                    let mut byte = 0u8;
                    for &b in bits {
                        byte = (byte << 1) | u8::from(b);
                    }
                    byte.reverse_bits()
                })
                .collect();
            if bytes.len() >= 17 && check_hdlc_fcs(&bytes) {
                let dst: String = bytes[..6].iter().map(|&b| (b >> 1) as char).collect();
                let src: String = bytes[7..13].iter().map(|&b| (b >> 1) as char).collect();
                println!("  *** FCS PASS at shift={shift}: dst={dst:?} src={src:?}");
                println!("      bytes: {:02X?}", &bytes[..bytes.len().min(30)]);
            }
        }

        // Try to show callsigns if FCS passes on any interpretation.
        for (label, bytes) in [("MSB-rev", &msb_reversed), ("LSB", &lsb_bytes)] {
            if bytes.len() >= 14 {
                let dst: String = bytes[..6].iter().map(|&b| (b >> 1) as char).collect();
                let src: String = bytes[7..13].iter().map(|&b| (b >> 1) as char).collect();
                println!("  {label} callsigns: dst={dst:?} src={src:?}");
            }
        }
        println!();
    }
}
