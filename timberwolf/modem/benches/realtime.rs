// SPDX-License-Identifier: ISC

//! Measures the real-time margin of every receiver that the daemon runs,
//! which is how many seconds of signal the receiver can process in one
//! second.
//!
//! Each receiver is built by `channel::receive`, as it is for a channel,
//! and is given at least one second of a fixed transmission.  The modem's
//! own transmitter makes the transmission by sending the same frames in
//! each framing that the receiver listens for, and the result is repeated
//! to the required length.  Nothing is random, so every run measures the
//! same work.
//!
//! A benchmark is named `realtime/RECEIVER/SAMPLE_RATE`, and its throughput
//! is counted in samples.  tools/bench.sh computes the margin from
//! criterion's estimates, as samples per second divided by the sample rate.
//! A new receiver is built for every pass, outside the timed part.
//!
//! PSK receivers take I/Q samples; the daemon's real-to-I/Q adapter
//! (twaudio) runs before them and is not measured here.
//!
//! Design: [tools](/docs/design/tools.md)
//!
//! Run with:  cargo bench -p twmodem --bench realtime

use std::time::Duration;

use criterion::{BatchSize, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};

use twl2::il2p::{FecLevelBit, TrailingCrc};
use twmodem::channel::receive::Receiver;
use twmodem::channel::{Modulation, Signal, Tx};
use twmodem::framing::{self, Framing};
use twmodem::psk::Mode;
use twmodem::psk::coding::Code;
use twmodem::psk::differential::Map;

const SAMPLE_RATE: f32 = 48000.0;

/// The number of samples that the daemon gives a receiver at a time, which
/// is the size of the audio callback's chunk.
const CHUNK: usize = 1024;

/// The framings that an AX.25 channel listens for at once, as in
/// example.kdl.
const AX25: [Framing; 3] = [Framing::Hdlc, Framing::Fx25, Framing::Il2p(TrailingCrc::Absent)];

const IEEE802154: [Framing; 1] = [Framing::Ieee802154];

const IL2PC: [Framing; 1] = [Framing::Il2p(TrailingCrc::Present)];

/// Returns an AX.25 UI frame from N0CALL to APRS that carries `index` and a
/// 32-octet text.  Every transmission is made of these frames.
fn payload(index: u8) -> Vec<u8> {
    let mut frame = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0".to_vec();
    frame.push(index);
    frame.extend_from_slice(b"timberwolf real-time margin test");
    frame
}

/// Returns a signal with four frames in each of `framings`.  Each framing
/// has a burst of its own, and the bursts are repeated to make at least one
/// second.
fn transmission(modulation: Modulation, framings: &[Framing]) -> Signal {
    let mut tx = Tx::new(modulation, SAMPLE_RATE);
    let mut bursts = framings.iter().map(|&framing| {
        let frames: Vec<Vec<bool>> = (0..4)
            .map(|index| {
                framing::frame(&payload(index), framing, FecLevelBit::Clear)
                    .expect("the frame encodes")
            })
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

/// Returns every receiver that the daemon builds, with the name that
/// tools/bench.sh reports it under.  They are AFSK 1200, G3RUH 9600, QPSK
/// and O-QPSK with each code at 1600 and 16000 symbols a second (the rates
/// that tools/channel.sh uses), 802.15.4's spread O-QPSK, and NinoTNC's
/// differential BPSK 1200 and QPSK 3600.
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
    for (map, name, symbol_rate, rrc_alpha) in
        [(Map::Bpsk, "bpsk1200", 1200.0, 0.9), (Map::Qpsk, "qpsk3600", 1800.0, 0.3)]
    {
        let modulation = Modulation::Differential { map, symbol_rate, rrc_alpha };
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
        group.bench_with_input(BenchmarkId::new(name, SAMPLE_RATE as u32), &signal, |b, signal| {
            b.iter_batched(
                || Receiver::new(modulation, SAMPLE_RATE, framings),
                |mut rx| signal.chunks(CHUNK).flat_map(|c| rx.process(c)).collect::<Vec<_>>(),
                BatchSize::LargeInput,
            )
        });
    }
    group.finish();
}

criterion_group!(benches, realtime);
criterion_main!(benches);
