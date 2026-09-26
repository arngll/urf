// SPDX-License-Identifier: ISC

//! Differential test of timberwolf's IL2P coder against KK4HEJ's il2p-test.
//!
//! Usage: il2p-differential REFERENCE SEED PACKETS RUNS INFO
//!
//! REFERENCE is tools/il2p-reference.c built against il2p-test.  PACKETS
//! seeded packets of each class are encoded by both coders and each decodes
//! the other's encoding.  Then RUNS packets with INFO information bytes are
//! sent through a binary symmetric channel at each bit error rate of the
//! sweep, and both decoders read the same corrupted bytes at sync tolerance
//! 1.  The report is JSON on stdout.
//!
//! Design: [IL2P wire decoding](../../../../docs/design/il2p-wire.md)

mod packets;
mod reference;

use std::collections::BTreeMap;
use std::error::Error;

use packets::{CLASSES, Class, Packets};
use rand_chacha::ChaCha8Rng;
use rand_distr::{Bernoulli, Distribution};
use reference::Reference;
use serde_json::{Value, json};
use testutil::coder::hex;
use twl2::il2p::{Il2pDecoder, TrailingCrc};
use twl2::il2p_encode::il2p_encode;

const SYNC_TOLERANCE: u32 = 1;

/// Bit error rates of the sweep: 1e-6 to 1e-1 in half decades, as in
/// il2p-test's README example.
const SWEEP_STEPS: i32 = 11;

fn receive(wire: &[u8]) -> Vec<Vec<u8>> {
    let mut decoder = Il2pDecoder::new(TrailingCrc::Present);
    let mut packets = Vec::new();
    for byte in wire {
        for bit in (0..8).rev() {
            if let Ok(Some(frame)) = decoder.push_bit(byte & (1 << bit) != 0) {
                packets.push(frame.data.to_vec());
            }
        }
    }
    packets
}

/// The disagreements between the coders on one packet, empty when none.
fn compare(
    reference: &mut Reference,
    class: Class,
    packet: &[u8],
) -> Result<Vec<&'static str>, Box<dyn Error>> {
    let ours = il2p_encode(packet, TrailingCrc::Present)?;
    let theirs = reference.encode(packet)?;
    let type_0 = match class {
        Class::Disputed => Some(reference.encode_type_0(packet)?),
        _ => None,
    };
    let checks = [
        (ours == *type_0.as_ref().unwrap_or(&theirs), "encoding"),
        (
            type_0.is_none() || ours != theirs,
            "disputed packet encoded alike",
        ),
        (
            receive(&theirs) == [packet],
            "timberwolf decoding il2p-test",
        ),
        (
            reference.decode(&ours)?.as_deref() == Ok(packet),
            "il2p-test decoding timberwolf",
        ),
    ];
    Ok(checks
        .into_iter()
        .filter_map(|(held, fault)| (!held).then_some(fault))
        .collect())
}

fn differential(
    reference: &mut Reference,
    seed: u64,
    count: usize,
) -> Result<Value, Box<dyn Error>> {
    let mut packets = Packets::new(seed, None);
    let mut mismatches = Vec::new();
    for class in CLASSES {
        for _ in 0..count {
            let packet = packets.generate(class);
            let faults = compare(reference, class, &packet)?;
            if !faults.is_empty() {
                mismatches.push(json!({"class": class, "packet": hex(&packet), "faults": faults}));
            }
        }
    }
    Ok(json!({"packets_per_class": count, "mismatches": mismatches}))
}

#[derive(Default, serde::Serialize)]
struct Step {
    ber: String,
    trials: usize,
    il2p_test: usize,
    timberwolf: usize,
    il2p_test_only: usize,
    timberwolf_only: usize,
    il2p_test_false: usize,
    timberwolf_false: usize,
}

fn corrupt(rng: &mut ChaCha8Rng, flip: &Bernoulli, wire: &[u8]) -> Vec<u8> {
    wire.iter()
        .map(|byte| (0..8).fold(*byte, |byte, bit| byte ^ u8::from(flip.sample(rng)) << bit))
        .collect()
}

fn step(
    reference: &mut Reference,
    packets: &mut Packets,
    ber: f64,
    runs: usize,
) -> Result<Step, Box<dyn Error>> {
    let flip = Bernoulli::new(ber)?;
    let mut step = Step {
        ber: format!("{ber:.3e}"),
        trials: runs,
        ..Step::default()
    };
    for run in 0..runs {
        let class = [Class::Translatable, Class::Untranslatable][run % 2];
        let packet = packets.generate(class);
        let wire = corrupt(packets.rng(), &flip, &reference.encode(&packet)?);
        let theirs = reference.decode(&wire)?;
        let ours = receive(&wire);
        let their_success = theirs.as_deref() == Ok(&packet[..]);
        let our_success = ours.iter().any(|decoded| *decoded == packet);
        step.il2p_test += usize::from(their_success);
        step.timberwolf += usize::from(our_success);
        step.il2p_test_only += usize::from(their_success && !our_success);
        step.timberwolf_only += usize::from(our_success && !their_success);
        step.il2p_test_false += usize::from(theirs.is_ok() && !their_success);
        step.timberwolf_false += ours.iter().filter(|decoded| **decoded != packet).count();
    }
    Ok(step)
}

fn sweep(
    reference: &mut Reference,
    seed: u64,
    runs: usize,
    info: usize,
) -> Result<Value, Box<dyn Error>> {
    let mut packets = Packets::new(seed, Some(info));
    let steps = (0..SWEEP_STEPS)
        .map(|index| {
            step(
                reference,
                &mut packets,
                10f64.powf(-6.0 + f64::from(index) / 2.0),
                runs,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({"info_bytes": info, "sync_tolerance": SYNC_TOLERANCE, "steps": steps}))
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [program, seed, count, runs, info] = args.as_slice() else {
        return Err("usage: il2p-differential REFERENCE SEED PACKETS RUNS INFO".into());
    };
    let seed: u64 = seed.parse()?;
    let mut reference = Reference::spawn(program, SYNC_TOLERANCE)?;
    let report = BTreeMap::from([
        (
            "differential",
            differential(&mut reference, seed, count.parse()?)?,
        ),
        (
            "sweep",
            sweep(&mut reference, seed, runs.parse()?, info.parse()?)?,
        ),
    ]);
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
