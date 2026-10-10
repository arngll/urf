// SPDX-License-Identifier: ISC

use super::matrix::{Case, Framing, Modem, Profile};
use rand_chacha::{
    ChaCha8Rng,
    rand_core::{RngCore, SeedableRng},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use twl2::il2p::TrailingCrc;
use twmodem::channel::{Modulation, Signal, Tx, receive};
use twmodem::framing;
use twmodem::psk::Mode;

fn modulation(profile: Profile) -> Modulation {
    match profile.modem {
        Modem::Afsk => Modulation::Afsk1200,
        Modem::G3ruh => Modulation::G3ruh9600,
        Modem::Psk { mode, rate } => Modulation::Psk {
            mode,
            symbol_rate: rate as f32,
            rrc_alpha: 0.25,
            coding: profile.coding,
        },
        Modem::Dsss => Modulation::Psk {
            mode: Mode::Oqpsk,
            symbol_rate: 16000.0,
            rrc_alpha: 0.25,
            coding: profile.coding,
        },
    }
}

fn framing(profile: Profile) -> framing::Framing {
    match profile.framing {
        Framing::Hdlc => framing::Framing::Hdlc,
        Framing::Fx25 => framing::Framing::Fx25,
        Framing::Il2p => framing::Framing::Il2p(TrailingCrc::Absent),
        Framing::Ieee802154 => framing::Framing::Ieee802154,
    }
}

enum Receiver {
    Afsk(receive::Afsk),
    G3ruh(Box<receive::G3ruh>),
    Psk(Box<receive::Psk>),
}

impl Receiver {
    fn new(profile: Profile) -> Self {
        let framings = [framing(profile)];
        match modulation(profile) {
            Modulation::Afsk1200 => Self::Afsk(receive::Afsk::new(
                &twmodem::pipeline::afsk_diversity_specs(48000.0),
                48000.0,
                &framings,
            )),
            Modulation::G3ruh9600 => Self::G3ruh(Box::new(receive::G3ruh::new(48000.0, &framings))),
            Modulation::Psk {
                mode,
                symbol_rate,
                rrc_alpha,
                coding,
            } => Self::Psk(Box::new(receive::Psk::new(
                mode,
                symbol_rate,
                48000.0,
                rrc_alpha,
                coding,
                &framings,
            ))),
            Modulation::Differential { .. } => {
                unreachable!("the channel matrix has no differential PSK")
            }
        }
    }

    fn process(&mut self, signal: &Signal) -> Result<Vec<receive::Event>, String> {
        match (self, signal) {
            (Self::Afsk(rx), Signal::Real(samples)) => Ok(samples
                .chunks(1024)
                .flat_map(|chunk| rx.process(chunk))
                .collect()),
            (Self::G3ruh(rx), Signal::Real(samples)) => Ok(samples
                .chunks(1024)
                .flat_map(|chunk| rx.process(chunk))
                .collect()),
            (Self::Psk(rx), Signal::Iq(samples)) => Ok(samples
                .chunks(1024)
                .flat_map(|chunk| rx.process(chunk))
                .collect()),
            _ => Err("transmit and receive sample domains disagree".into()),
        }
    }
}

fn frames() -> Vec<Vec<u8>> {
    let mut rng = ChaCha8Rng::seed_from_u64(42);
    (0..4)
        .map(|index| {
            let mut frame =
                b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0".to_vec();
            frame.push(index);
            let mut payload = [0; 31];
            rng.fill_bytes(&mut payload);
            frame.extend(payload);
            frame
        })
        .chain([0x21, 0x41].map(|control| {
            [
                b"\x82\xa0\xa4\xa6\x40\x40\xe0\x9c\x60\x86\x82\x98\x98\x61".as_slice(),
                &[control],
            ]
            .concat()
        }))
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn burst(tx: &mut Tx, frame: &[u8], profile: Profile) -> Result<Signal, String> {
    let framing = framing(profile);
    let modulation = modulation(profile);
    let bits = framing::burst(
        &framing::preamble(framing, modulation, None),
        &[framing::frame(frame, framing)?],
        &framing::tail(framing, modulation, None),
    );
    Ok(tx.burst(&bits, framing))
}

fn turned(burst: Result<Signal, String>, phase: Option<&f64>) -> Result<Signal, String> {
    Ok(match (burst?, phase) {
        (Signal::Iq(samples), Some(&phase)) => Signal::Iq(super::impairment::turn(&samples, phase)),
        (burst, _) => burst,
    })
}

fn waveform(
    tx: &mut Tx,
    frames: &[Vec<u8>],
    profile: Profile,
    phases: &[f64],
) -> Result<Signal, String> {
    let mut bursts = frames
        .iter()
        .enumerate()
        .map(|(index, frame)| turned(burst(tx, frame, profile), phases.get(index)));
    let mut signal = bursts.next().ok_or("no transmitted frames")??;
    for burst in bursts {
        match (&mut signal, burst?) {
            (Signal::Real(samples), Signal::Real(next)) => samples.extend(next),
            (Signal::Iq(samples), Signal::Iq(next)) => samples.extend(next),
            _ => return Err("transmit sample domain changed between frames".into()),
        }
    }
    Ok(signal)
}

pub(super) fn received(case: Case, seed: u64) -> Result<Signal, String> {
    let frames = frames();
    let mut tx = Tx::new(modulation(case.profile), 48000.0);
    let phases = if case.phase {
        super::impairment::phases(seed, frames.len())
    } else {
        Vec::new()
    };
    Ok(super::medium::apply(
        waveform(&mut tx, &frames, case.profile, &phases)?,
        case,
        seed,
    ))
}

pub(super) fn sent(case: Case) -> Value {
    let sent: Vec<_> = frames().iter().map(|frame| hex(frame)).collect();
    json!({"parameters":case.parameters(), "sent":sent})
}

pub(super) fn measured(case: Case, signal: &Signal) -> Result<Value, String> {
    let mut rx = Receiver::new(case.profile);
    let decoded: BTreeSet<_> = rx
        .process(signal)?
        .into_iter()
        .filter_map(|event| match event {
            receive::Event::Decoded { payload, .. } => Some(hex(&payload)),
            receive::Event::Rejected(_) => None,
        })
        .collect();
    let mut report = sent(case);
    report["decoded"] = json!(decoded);
    Ok(report)
}

pub(super) fn run(case: Case, seed: u64) -> Result<Value, String> {
    measured(case, &received(case, seed)?)
}
