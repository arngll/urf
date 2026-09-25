use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::Path;

use hound::WavReader;
use twl2::hdlc::HdlcDecoder;
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{Pipeline, afsk_diversity_specs};

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize)]
struct Decoded {
    hex: String,
    well_formed: bool,
}

impl Decoded {
    fn parse(bytes: &[u8]) -> Self {
        Self {
            hex: bytes.iter().map(|b| format!("{b:02x}")).collect(),
            well_formed: protocol::ax25::Frame::parse(bytes).is_ok(),
        }
    }
}

struct Frames {
    nrzi: NrziDecoder,
    hdlc: HdlcDecoder,
    unique: BTreeSet<Decoded>,
    buffer: [u8; 4096],
}

impl Frames {
    fn new() -> Self {
        Self {
            nrzi: NrziDecoder::new(),
            hdlc: HdlcDecoder::new(),
            unique: BTreeSet::new(),
            buffer: [0; 4096],
        }
    }

    fn feed(&mut self, symbols: &[bool]) {
        for &symbol in symbols {
            let bit = self.nrzi.decode(symbol);
            match self.hdlc.push_bit(bit, &mut self.buffer) {
                Ok(Some(frame)) => {
                    self.unique.insert(Decoded::parse(&frame));
                }
                Ok(None) => {}
                Err(_) => self.hdlc = HdlcDecoder::new(),
            }
        }
    }
}

fn decode(
    path: &Path,
    phase: Option<f32>,
) -> Result<BTreeMap<String, BTreeSet<Decoded>>, Box<dyn Error>> {
    let mut reader = WavReader::open(path)?;
    let spec = reader.spec();
    if spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
        || spec.channels == 0
    {
        return Err("expected 16-bit PCM WAV with at least one channel".into());
    }
    let mut specs = afsk_diversity_specs(spec.sample_rate as f32);
    if let Some(phase) = phase {
        for spec in &mut specs {
            spec.timing.phase_correction = phase;
        }
    }
    let mut pipeline = Pipeline::from_specs(&specs, spec.sample_rate as f32);
    let mut paths: Vec<Frames> = (0..pipeline.num_paths()).map(|_| Frames::new()).collect();
    let mut samples = reader.samples::<i16>();
    loop {
        let interleaved: Vec<i16> = samples
            .by_ref()
            .take(1024 * usize::from(spec.channels))
            .collect::<Result<_, _>>()?;
        if interleaved.is_empty() {
            break;
        }
        let mono: Vec<f32> = interleaved
            .iter()
            .step_by(usize::from(spec.channels))
            .map(|&s| f32::from(s) / 32768.0)
            .collect();
        for (frames, symbols) in paths.iter_mut().zip(pipeline.process(&mono)) {
            frames.feed(symbols);
        }
    }
    let combined = paths
        .iter()
        .flat_map(|p| p.unique.iter().cloned())
        .collect();
    let mut result: BTreeMap<_, _> = paths
        .into_iter()
        .enumerate()
        .map(|(i, p)| (format!("path-{i}"), p.unique))
        .collect();
    result.insert("multi".into(), combined);
    Ok(result)
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (file, phase) = match args.as_slice() {
        [file] => (file, None),
        [file, flag, phase] if flag == "--phase-correction" => (file, Some(phase.parse::<f32>()?)),
        _ => return Err("usage: decode WAV [--phase-correction FACTOR]".into()),
    };
    if phase.is_some_and(|p| !p.is_finite() || !(0.0..=1.0).contains(&p)) {
        return Err("phase correction must be finite and between 0 and 1".into());
    }
    println!(
        "{}",
        serde_json::to_string(&decode(Path::new(file), phase)?)?
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        println!(
            "{}",
            serde_json::json!({"blocked": true, "error": error.to_string()})
        );
        std::process::exit(2);
    }
}
