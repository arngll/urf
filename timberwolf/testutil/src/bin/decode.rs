use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::Path;

use serde_json::{Value, json};
use testutil::wav::Track;
use twaudio::iq_adapter::{IqAdapter, IqMode};
use twl2::fcs::check_hdlc_fcs;
use twl2::hdlc::HdlcDecoder;
use twl2::il2p::TrailingCrc;
use twmodem::channel::Samples;
use twmodem::channel::receive::{self, Event, Receiver};
use twmodem::framing::Framing;
use twmodem::g3ruh::G3ruh9600Demod;
use twmodem::g3ruh::descrambler::G3ruhDescrambler;
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{
    CondSpec, CorrSpec, PathSpec, Pipeline, TimingSpec, afsk_diversity_specs, afsk_single_path,
};
use twmodem::psk::differential::Map;

const USAGE: &str = "usage: decode WAV [--phase-correction FACTOR | --modem bpsk1200|qpsk3600 | --g3ruh | --paths | --stats [--g3ruh] | --bits | --slicer | --chase]";

const CHUNK: usize = 1024;

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize)]
struct Decoded {
    hex: String,
    well_formed: bool,
}

impl Decoded {
    fn parse(bytes: &[u8]) -> Self {
        Self { hex: hex::encode(bytes), well_formed: protocol::ax25::Frame::parse(bytes).is_ok() }
    }
}

/// One of NinoTNC's differential PSK modes, as KK4HEJ's modem-test-snr
/// tracks describe them.
#[derive(Debug, PartialEq)]
struct NinoTnc {
    map: Map,
    carrier_hz: f32,
    symbol_rate: f32,
    rrc_alpha: f32,
}

impl NinoTnc {
    fn named(name: &str) -> Option<Self> {
        match name {
            "bpsk1200" => Some(Self {
                map: Map::Bpsk,
                carrier_hz: 1500.0,
                symbol_rate: 1200.0,
                rrc_alpha: 0.9,
            }),
            "qpsk3600" => Some(Self {
                map: Map::Qpsk,
                carrier_hz: 1650.0,
                symbol_rate: 1800.0,
                rrc_alpha: 0.3,
            }),
            _ => None,
        }
    }

    /// The unique IL2P frames, trailing CRC confirmed, the mode decodes
    /// from the audio of `reader`.
    fn decode(&self, track: Track) -> Result<BTreeMap<String, BTreeSet<Decoded>>, Box<dyn Error>> {
        let sample_rate = track.sample_rate();
        let mut adapter =
            IqAdapter::new(IqMode::Carrier { carrier_hz: self.carrier_hz }, sample_rate);
        let mut rx = receive::Differential::new(
            self.map,
            self.symbol_rate,
            sample_rate,
            self.rrc_alpha,
            &[Framing::Il2p(TrailingCrc::Present)],
        );
        let mut unique = BTreeSet::new();
        let mut baseband = Vec::new();
        for mono in track.chunks(CHUNK) {
            let mono = mono?;
            baseband.resize(mono.len(), Default::default());
            let len = adapter.to_iq(&mono, &mut baseband);
            unique.extend(decoded(rx.process(&baseband[..len])));
        }
        Ok(BTreeMap::from([("differential".into(), unique)]))
    }
}

/// The next 1024 samples of `reader`'s channel zero, scaled to +/-1;
/// `None` at the end.
fn decoded(events: Vec<Event>) -> impl Iterator<Item = Decoded> {
    events.into_iter().filter_map(|event| match event {
        Event::Decoded { payload, .. } => Some(Decoded::parse(&payload)),
        Event::Rejected(_) => None,
    })
}

fn decode(
    track: Track,
    phase: Option<f32>,
) -> Result<BTreeMap<String, BTreeSet<Decoded>>, Box<dyn Error>> {
    let sample_rate = track.sample_rate();
    let mut specs = afsk_diversity_specs(sample_rate);
    if let Some(phase) = phase {
        for spec in &mut specs {
            spec.timing.phase_correction = phase;
        }
    }
    let mut afsk = receive::Afsk::new(&specs, sample_rate, &[Framing::Hdlc]);
    let mut paths: Vec<BTreeSet<Decoded>> = vec![BTreeSet::new(); specs.len()];
    for mono in track.chunks(CHUNK) {
        for (unique, events) in paths.iter_mut().zip(afsk.paths(&mono?)) {
            unique.extend(decoded(events));
        }
    }
    let combined = paths.iter().flatten().cloned().collect();
    let mut result: BTreeMap<_, _> =
        paths.into_iter().enumerate().map(|(i, unique)| (format!("path-{i}"), unique)).collect();
    result.insert("multi".into(), combined);
    Ok(result)
}

fn g3ruh(track: Track) -> Result<BTreeSet<Decoded>, Box<dyn Error>> {
    let mut rx = receive::G3ruh::new(track.sample_rate(), &[Framing::Hdlc]);
    let mut unique = BTreeSet::new();
    for mono in track.chunks(CHUNK) {
        unique.extend(decoded(rx.process(&mono?)));
    }
    Ok(unique)
}

fn configurations(sr: f32) -> Vec<(&'static str, PathSpec)> {
    let single = afsk_single_path(sr);
    let window = |symbols: f32| CorrSpec {
        window_len: ((single.corr.window_len as f32) * symbols) as usize,
        ..single.corr.clone()
    };
    let cond = |dc_block, agc, pre_emphasis| CondSpec { dc_block, agc, pre_emphasis };
    let sampled = |phase_correction| TimingSpec { phase_correction, interpolate: false };
    vec![
        ("flat-default", single.clone()),
        ("flat-wide", PathSpec { corr: window(1.5), ..single.clone() }),
        ("flat-long", PathSpec { corr: window(1.25), timing: sampled(0.05), ..single.clone() }),
        ("flat-fast", PathSpec { corr: window(1.25), timing: sampled(0.1), ..single.clone() }),
        ("deemph", PathSpec { cond: cond(false, false, true), ..single.clone() }),
        (
            "deemph-wide",
            PathSpec { cond: cond(false, false, true), corr: window(1.25), ..single.clone() },
        ),
        (
            "deemph-fast",
            PathSpec {
                cond: cond(false, false, true),
                corr: window(1.25),
                timing: sampled(0.1),
                ..single.clone()
            },
        ),
        ("flat-dcblock", PathSpec { cond: cond(true, false, false), ..single.clone() }),
        ("flat-agc", PathSpec { cond: cond(false, true, false), ..single.clone() }),
        ("flat-dcblock-agc", PathSpec { cond: cond(true, true, false), ..single.clone() }),
        ("deemph-dcblock-agc", PathSpec { cond: cond(true, true, true), ..single }),
    ]
}

fn paths(track: Track) -> Result<Value, Box<dyn Error>> {
    let sr = track.sample_rate();
    let samples = track.samples()?;
    let mut all: BTreeSet<Decoded> = BTreeSet::new();
    let mut per_config = BTreeMap::new();
    for (name, spec) in configurations(sr) {
        let mut rx = Receiver::afsk(&[spec], sr, &[Framing::Hdlc]);
        let frames: Vec<Decoded> = samples
            .chunks(CHUNK)
            .flat_map(|chunk| decoded(rx.process(Samples::Real(chunk))))
            .collect();
        let unique: BTreeSet<Decoded> = frames.iter().cloned().collect();
        per_config.insert(name, json!({"frames": frames.len(), "unique": unique.len()}));
        all.extend(unique);
    }
    Ok(json!({"configurations": per_config, "unique": all.len()}))
}

fn bits(samples: &[f32], sr: f32, g3ruh: bool) -> Vec<bool> {
    let mut nrzi = NrziDecoder::new();
    if g3ruh {
        let mut demod = G3ruh9600Demod::new(sr);
        let mut descrambler = G3ruhDescrambler::new();
        samples
            .chunks(CHUNK)
            .flat_map(|chunk| demod.process(chunk))
            .map(|symbol| descrambler.descramble_bit(nrzi.decode(symbol)))
            .collect()
    } else {
        let mut demod = Pipeline::from_specs(&[afsk_single_path(sr)], sr);
        samples
            .chunks(CHUNK)
            .flat_map(|chunk| demod.process(chunk)[0].clone())
            .map(|symbol| nrzi.decode(symbol))
            .collect()
    }
}

fn flags(bits: &[bool]) -> Vec<usize> {
    let mut shift = 0u8;
    bits.iter()
        .enumerate()
        .filter_map(|(i, &bit)| {
            shift = (shift << 1) | u8::from(bit);
            (shift == 0x7E).then_some(i)
        })
        .collect()
}

fn hdlc(bits: impl Iterator<Item = bool>) -> (u32, u32) {
    let mut hdlc = HdlcDecoder::new();
    let mut buf = [0u8; 4096];
    let (mut frames, mut aborts) = (0, 0);
    for bit in bits {
        match hdlc.push_bit(bit, &mut buf) {
            Ok(Some(_)) => frames += 1,
            Ok(None) => {}
            Err(_) => {
                aborts += 1;
                hdlc = HdlcDecoder::new();
            }
        }
    }
    (frames, aborts)
}

fn statistics(bits: &[bool]) -> Value {
    let ones = bits.iter().filter(|&&b| b).count();
    let (mut longest, mut run, mut runs_of_six) = (0u32, 0u32, 0u32);
    for &bit in bits.iter().chain(&[false]) {
        if bit {
            run += 1;
            longest = longest.max(run);
        } else {
            runs_of_six += u32::from(run >= 6);
            run = 0;
        }
    }
    let (frames, aborts) = hdlc(bits.iter().copied());
    let (inverted_frames, inverted_aborts) = hdlc(bits.iter().map(|&bit| !bit));
    json!({
        "bits": {"total": bits.len(), "ones": ones, "zeros": bits.len() - ones},
        "flags": flags(bits).len(),
        "runs_6plus_ones": runs_of_six,
        "max_ones_run": longest,
        "hdlc_normal": {"frames": frames, "aborts": aborts},
        "hdlc_inverted": {"frames": inverted_frames, "aborts": inverted_aborts},
    })
}

fn stats(track: Track, g3ruh: bool) -> Result<Value, Box<dyn Error>> {
    let sr = track.sample_rate();
    let samples = track.samples()?;
    let baud = if g3ruh { 9600.0 } else { 1200.0 };
    let mut report = statistics(&bits(&samples, sr, g3ruh));
    report["samples"] = json!(samples.len());
    report["sample_rate"] = json!(sr);
    report["bits"]["expected"] = json!((samples.len() as f64 / f64::from(sr) * baud) as u64);
    Ok(report)
}

fn destuffed(bits: &[bool]) -> Option<Vec<bool>> {
    let mut out = Vec::new();
    let mut ones = 0u8;
    for &bit in bits {
        if bit {
            ones += 1;
            if ones >= 7 {
                return None;
            }
            out.push(bit);
        } else if ones == 5 {
            ones = 0;
        } else {
            ones = 0;
            out.push(bit);
        }
    }
    Some(out)
}

fn gaps(track: Track) -> Result<Value, Box<dyn Error>> {
    let sr = track.sample_rate();
    let bits = bits(&track.samples()?, sr, true);
    let flags = flags(&bits);
    let gaps: Vec<Value> = flags
        .windows(2)
        .map(|pair| {
            let (start, end) = (pair[0] + 1, pair[1].saturating_sub(7));
            if end <= start + 8 {
                return json!({"start": start, "end": end, "short": true});
            }
            match destuffed(&bits[start..end]) {
                None => json!({"start": start, "end": end, "abort": true}),
                Some(data) => {
                    let bytes: Vec<u8> = data
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .map(|byte| {
                            byte.iter().fold(0u8, |acc, &b| (acc << 1) | u8::from(b)).reverse_bits()
                        })
                        .collect();
                    json!({
                        "start": start, "end": end, "destuffed": data.len(),
                        "fcs": (bytes.len() >= 17).then(|| check_hdlc_fcs(&bytes)),
                    })
                }
            }
        })
        .collect();
    Ok(json!({"bits": bits.len(), "flags": flags, "gaps": gaps}))
}

fn slicer(track: Track) -> Result<Value, Box<dyn Error>> {
    let sr = track.sample_rate();
    let samples = track.samples()?;
    let per_bit = (sr / 9600.0).round() as usize;
    let sliced = |phase: usize, nrzi: bool| -> Value {
        let mut decoder = NrziDecoder::new();
        let mut descrambler = G3ruhDescrambler::new();
        let bits: Vec<bool> = samples
            .iter()
            .skip(phase)
            .step_by(per_bit)
            .map(|&s| {
                let raw = s >= 0.0;
                descrambler.descramble_bit(if nrzi { decoder.decode(raw) } else { raw })
            })
            .collect();
        let (frames, _) = hdlc(bits.iter().copied());
        json!({"phase": phase, "bits": bits.len(), "flags": flags(&bits).len(), "frames": frames})
    };
    let found = |nrzi: bool| -> Vec<Value> {
        (0..per_bit)
            .map(|phase| sliced(phase, nrzi))
            .filter(|v| v["frames"].as_u64() > Some(0) || v["flags"].as_u64() > Some(10))
            .collect()
    };
    Ok(json!({"samples_per_bit": per_bit, "nrzi": found(true), "without_nrzi": found(false)}))
}

fn chase(track: Track) -> Result<Value, Box<dyn Error>> {
    let sr = track.sample_rate();
    let samples = track.samples()?;
    let (hard, _) = hdlc(bits(&samples, sr, true).into_iter());
    let mut demod = G3ruh9600Demod::new(sr);
    let mut nrzi = NrziDecoder::new();
    let mut descrambler = G3ruhDescrambler::new();
    let mut hdlc = HdlcDecoder::new();
    let mut buf = [0u8; 4096];
    let mut soft = Vec::new();
    let (mut frames, mut aborts) = (0u32, 0u32);
    for chunk in samples.chunks(CHUNK) {
        for (symbol, confidence) in demod.process_soft(chunk) {
            let bit = descrambler.descramble_bit(nrzi.decode(symbol));
            match hdlc.push_bit_soft(bit, confidence, &mut buf, &mut soft) {
                Ok(Some(_)) => frames += 1,
                Ok(None) => {}
                Err(_) => {
                    aborts += 1;
                    soft.clear();
                    hdlc = HdlcDecoder::new();
                }
            }
        }
    }
    Ok(json!({
        "hard_frames": hard,
        "chase_frames": frames,
        "chase_bonus": i64::from(frames) - i64::from(hard),
        "aborts": aborts,
    }))
}

#[derive(Debug, PartialEq)]
enum Decoder {
    Afsk { phase: Option<f32> },
    Psk(NinoTnc),
    G3ruh,
    Paths,
    Stats { g3ruh: bool },
    Bits,
    Slicer,
    Chase,
}

fn invocation(args: &[String]) -> Result<(&Path, Decoder), Box<dyn Error>> {
    let [file, options @ ..] = args else { return Err(USAGE.into()) };
    let decoder = match options {
        [] => Decoder::Afsk { phase: None },
        [flag, phase] if flag == "--phase-correction" => {
            Decoder::Afsk { phase: Some(phase_correction(phase)?) }
        }
        [flag, modem] if flag == "--modem" => Decoder::Psk(NinoTnc::named(modem).ok_or(USAGE)?),
        [flag] if flag == "--g3ruh" => Decoder::G3ruh,
        [flag] if flag == "--paths" => Decoder::Paths,
        [flag] if flag == "--stats" => Decoder::Stats { g3ruh: false },
        [a, b] if (a == "--stats" && b == "--g3ruh") || (a == "--g3ruh" && b == "--stats") => {
            Decoder::Stats { g3ruh: true }
        }
        [flag] if flag == "--bits" => Decoder::Bits,
        [flag] if flag == "--slicer" => Decoder::Slicer,
        [flag] if flag == "--chase" => Decoder::Chase,
        _ => return Err(USAGE.into()),
    };
    Ok((Path::new(file), decoder))
}

fn phase_correction(text: &str) -> Result<f32, Box<dyn Error>> {
    let phase = text.parse::<f32>()?;
    if !(0.0..=1.0).contains(&phase) {
        return Err("phase correction must be finite and between 0 and 1".into());
    }
    Ok(phase)
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (file, decoder) = invocation(&args)?;
    let track = Track::open(file)?;
    let report = match decoder {
        Decoder::Afsk { phase } => json!(decode(track, phase)?),
        Decoder::Psk(modem) => json!(modem.decode(track)?),
        Decoder::G3ruh => json!({"g3ruh": g3ruh(track)?}),
        Decoder::Paths => paths(track)?,
        Decoder::Stats { g3ruh } => stats(track, g3ruh)?,
        Decoder::Bits => gaps(track)?,
        Decoder::Slicer => slicer(track)?,
        Decoder::Chase => chase(track)?,
    };
    println!("{report}");
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        println!("{}", serde_json::json!({"blocked": true, "error": error.to_string()}));
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn each_option_names_its_mode() {
        let mode = |words: &[&str]| invocation(&args(words)).map(|(_, decoder)| decoder).ok();
        assert_eq!(mode(&["a.wav"]), Some(Decoder::Afsk { phase: None }));
        assert_eq!(
            mode(&["a.wav", "--phase-correction", "0.25"]),
            Some(Decoder::Afsk { phase: Some(0.25) })
        );
        assert_eq!(mode(&["a.wav", "--g3ruh"]), Some(Decoder::G3ruh));
        assert_eq!(mode(&["a.wav", "--paths"]), Some(Decoder::Paths));
        assert_eq!(mode(&["a.wav", "--stats"]), Some(Decoder::Stats { g3ruh: false }));
        assert_eq!(mode(&["a.wav", "--stats", "--g3ruh"]), Some(Decoder::Stats { g3ruh: true }));
        assert_eq!(mode(&["a.wav", "--g3ruh", "--stats"]), Some(Decoder::Stats { g3ruh: true }));
        assert_eq!(mode(&["a.wav", "--bits"]), Some(Decoder::Bits));
        assert_eq!(mode(&["a.wav", "--slicer"]), Some(Decoder::Slicer));
        assert_eq!(mode(&["a.wav", "--chase"]), Some(Decoder::Chase));
        assert_eq!(mode(&[]), None);
        assert_eq!(mode(&["a.wav", "--modem", "fsk"]), None);
        assert_eq!(mode(&["a.wav", "--phase-correction", "2"]), None);
    }

    const FLAG: [bool; 8] = [false, true, true, true, true, true, true, false];

    #[test]
    fn flags_end_where_01111110_does() {
        let bits: Vec<bool> = [FLAG, FLAG].concat();
        assert_eq!(flags(&bits), [7, 15]);
        assert_eq!(flags(&[true; 16]), Vec::<usize>::new());
    }

    #[test]
    fn statistics_count_bits_flags_runs_and_hdlc_frames() {
        let bits: Vec<bool> = [FLAG, [true; 8], FLAG].concat();
        let report = statistics(&bits);
        assert_eq!(report["bits"], json!({"total": 24, "ones": 20, "zeros": 4}));
        assert_eq!(report["flags"], 2);
        assert_eq!(report["runs_6plus_ones"], 3);
        assert_eq!(report["max_ones_run"], 8);
        assert_eq!(report["hdlc_normal"]["frames"], 0);
        assert_eq!(report["hdlc_inverted"]["frames"], 0);
    }

    #[test]
    fn destuffing_drops_the_zero_after_five_ones_and_aborts_at_seven() {
        let five_ones_then_zero = [true, true, true, true, true, false, true];
        assert_eq!(destuffed(&five_ones_then_zero), Some(vec![true, true, true, true, true, true]));
        assert_eq!(destuffed(&[false, true, false]), Some(vec![false, true, false]));
        assert_eq!(destuffed(&[true; 7]), None);
    }

    #[test]
    fn the_configurations_are_eleven_single_paths_named_apart() {
        let names: Vec<&str> = configurations(48000.0).iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "flat-default",
                "flat-wide",
                "flat-long",
                "flat-fast",
                "deemph",
                "deemph-wide",
                "deemph-fast",
                "flat-dcblock",
                "flat-agc",
                "flat-dcblock-agc",
                "deemph-dcblock-agc"
            ]
        );
        assert_eq!(configurations(48000.0)[1].1.corr.window_len, 12);
    }
}
