// SPDX-License-Identifier: ISC

//! Real-time margin of every receiver the daemon runs: how many seconds
//! of signal each one takes in a second.
//!
//! Each benchmark feeds a receiver, as `channel::receive` builds it for
//! a channel, at least one second of a pinned transmission: the same
//! frames, keyed in each framing it listens for, made by the modem's
//! own transmitter and repeated to length.  Nothing is drawn at random,
//! so every run measures the same work.  A benchmark is named
//! `realtime/RECEIVER/SAMPLE_RATE` and counts its throughput in
//! samples, so that tools/bench.sh reads the margin from criterion's
//! estimates as samples a second over the sample rate.  The receiver is
//! built afresh, outside the timing, for every pass.
//!
//! PSK receivers take I/Q samples; the daemon's real-to-I/Q adapter
//! (twaudio) runs before them and is not measured here.
//!
//! Design: [tools](../../../docs/design/tools.md)
//!
//! Run with:  cargo bench -p twmodem --bench realtime

use std::time::Duration;

use criterion::{BatchSize, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};

use twl2::il2p::TrailingCrc;
use twmodem::channel::{Modulation, Signal, Tx, receive};
use twmodem::framing::{self, Framing};
use twmodem::psk::Mode;
use twmodem::psk::coding::Code;
use twmodem::psk::differential::Map;

const SAMPLE_RATE: f32 = 48000.0;

/// The audio callback's chunk, as the daemon hands samples to a receiver.
const CHUNK: usize = 1024;

/// The framings an AX.25 channel listens for at once, as example.kdl's.
const AX25: [Framing; 3] = [
    Framing::Hdlc,
    Framing::Fx25,
    Framing::Il2p(TrailingCrc::Absent),
];

const IEEE802154: [Framing; 1] = [Framing::Ieee802154];

const IL2PC: [Framing; 1] = [Framing::Il2p(TrailingCrc::Present)];

/// An AX.25 UI frame from N0CALL to APRS, numbered `index`, with a
/// 32-octet text: the frames every transmission carries.
fn payload(index: u8) -> Vec<u8> {
    let mut frame = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0".to_vec();
    frame.push(index);
    frame.extend_from_slice(b"timberwolf real-time margin test");
    frame
}

/// A receiver and the samples it takes.
enum Receiver {
    Afsk(receive::Afsk),
    G3ruh(Box<receive::G3ruh>),
    Psk(Box<receive::Psk>),
    Differential(Box<receive::Differential>),
}

impl Receiver {
    fn new(modulation: Modulation, framings: &[Framing]) -> Self {
        match modulation {
            Modulation::Afsk1200 => Self::Afsk(receive::Afsk::new(
                &twmodem::pipeline::afsk_diversity_specs(SAMPLE_RATE),
                SAMPLE_RATE,
                framings,
            )),
            Modulation::G3ruh9600 => {
                Self::G3ruh(Box::new(receive::G3ruh::new(SAMPLE_RATE, framings)))
            }
            Modulation::Psk {
                mode,
                symbol_rate,
                rrc_alpha,
                coding,
            } => Self::Psk(Box::new(receive::Psk::new(
                mode,
                symbol_rate,
                SAMPLE_RATE,
                rrc_alpha,
                coding,
                framings,
            ))),
            Modulation::Differential {
                map,
                symbol_rate,
                rrc_alpha,
            } => Self::Differential(Box::new(receive::Differential::new(
                map,
                symbol_rate,
                SAMPLE_RATE,
                rrc_alpha,
                framings,
            ))),
        }
    }

    /// Every event the receiver makes of `signal`, a chunk at a time.
    fn process(&mut self, signal: &Signal) -> Vec<receive::Event> {
        match (self, signal) {
            (Self::Afsk(rx), Signal::Real(samples)) => {
                samples.chunks(CHUNK).flat_map(|c| rx.process(c)).collect()
            }
            (Self::G3ruh(rx), Signal::Real(samples)) => {
                samples.chunks(CHUNK).flat_map(|c| rx.process(c)).collect()
            }
            (Self::Psk(rx), Signal::Iq(samples)) => {
                samples.chunks(CHUNK).flat_map(|c| rx.process(c)).collect()
            }
            (Self::Differential(rx), Signal::Iq(samples)) => {
                samples.chunks(CHUNK).flat_map(|c| rx.process(c)).collect()
            }
            _ => unreachable!("the transmitter and receiver of one modulation share a domain"),
        }
    }
}

/// Four frames in each of `framings`, one keying per framing, repeated
/// until there is at least a second of it.
fn transmission(modulation: Modulation, framings: &[Framing]) -> Signal {
    let mut tx = Tx::new(modulation, SAMPLE_RATE);
    let mut bursts = framings.iter().map(|&framing| {
        let frames: Vec<Vec<bool>> = (0..4)
            .map(|index| framing::frame(&payload(index), framing).expect("the frame encodes"))
            .collect();
        let bits = framing::burst(
            &framing::preamble(framing, modulation, None),
            &frames,
            &framing::tail(framing, modulation, None),
        );
        tx.burst(&bits, framing)
    });
    let once = bursts.next().expect("a receiver listens for a framing");
    let once = bursts.fold(once, |signal, burst| match (signal, burst) {
        (Signal::Real(mut a), Signal::Real(b)) => {
            a.extend(b);
            Signal::Real(a)
        }
        (Signal::Iq(mut a), Signal::Iq(b)) => {
            a.extend(b);
            Signal::Iq(a)
        }
        _ => unreachable!("one transmitter keeps one sample domain"),
    });
    let second = SAMPLE_RATE as usize;
    match once {
        Signal::Real(s) => Signal::Real(s.repeat(second.div_ceil(s.len()))),
        Signal::Iq(s) => Signal::Iq(s.repeat(second.div_ceil(s.len()))),
    }
}

fn samples(signal: &Signal) -> usize {
    match signal {
        Signal::Real(s) => s.len(),
        Signal::Iq(s) => s.len(),
    }
}

/// Every receiver the daemon builds, by the name tools/bench.sh reports
/// it under: AFSK 1200, G3RUH 9600, QPSK and O-QPSK at the channel
/// gate's 1600 and 16000 symbols a second under each code,
/// 802.15.4's O-QPSK spreading, and NinoTNC's differential BPSK 1200
/// and QPSK 3600.
fn receivers() -> Vec<(String, Modulation, &'static [Framing])> {
    let mut all: Vec<(String, Modulation, &'static [Framing])> = vec![
        ("afsk1200".into(), Modulation::Afsk1200, &AX25),
        ("g3ruh9600".into(), Modulation::G3ruh9600, &AX25),
    ];
    for (mode, name) in [(Mode::Qpsk, "qpsk"), (Mode::Oqpsk, "oqpsk")] {
        for symbol_rate in [1600, 16000] {
            for (coding, code) in [
                (Code::None, "none"),
                (Code::ViterbiK7, "viterbi-k7"),
                (Code::LdpcTc512, "ldpc-tc512"),
            ] {
                let modulation = Modulation::Psk {
                    mode,
                    symbol_rate: symbol_rate as f32,
                    rrc_alpha: 0.25,
                    coding,
                };
                all.push((format!("{name}{symbol_rate}-{code}"), modulation, &AX25));
            }
        }
    }
    let dsss = Modulation::Psk {
        mode: Mode::Oqpsk,
        symbol_rate: 16000.0,
        rrc_alpha: 0.25,
        coding: Code::None,
    };
    all.push(("ieee802154".into(), dsss, &IEEE802154));
    for (map, name, symbol_rate, rrc_alpha) in [
        (Map::Bpsk, "bpsk1200", 1200.0, 0.9),
        (Map::Qpsk, "qpsk3600", 1800.0, 0.3),
    ] {
        let modulation = Modulation::Differential {
            map,
            symbol_rate,
            rrc_alpha,
        };
        all.push((format!("{name}-differential"), modulation, &IL2PC));
    }
    all
}

fn realtime(c: &mut Criterion) {
    let mut group = c.benchmark_group("realtime");
    group
        .sample_size(10)
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(5));
    for (name, modulation, framings) in receivers() {
        let signal = transmission(modulation, framings);
        group.throughput(Throughput::Elements(samples(&signal) as u64));
        group.bench_with_input(
            BenchmarkId::new(name, SAMPLE_RATE as u32),
            &signal,
            |b, signal| {
                b.iter_batched(
                    || Receiver::new(modulation, framings),
                    |mut rx| rx.process(signal),
                    BatchSize::LargeInput,
                )
            },
        );
    }
    group.finish();
}

criterion_group!(benches, realtime);
criterion_main!(benches);
