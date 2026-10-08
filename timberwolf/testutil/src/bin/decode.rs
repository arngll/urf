use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::Path;

use hound::WavReader;
use twaudio::iq_adapter::{IqAdapter, IqMode};
use twl2::hdlc::HdlcDecoder;
use twl2::il2p::TrailingCrc;
use twmodem::channel::receive;
use twmodem::framing::Framing;
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{Pipeline, afsk_diversity_specs};
use twmodem::psk::differential::Map;

const USAGE: &str = "usage: decode WAV [--phase-correction FACTOR | --modem bpsk1200|qpsk3600]";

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

/// One of NinoTNC's differential PSK modes, as KK4HEJ's modem-test-snr
/// tracks describe them.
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
    fn decode(
        &self,
        reader: &mut WavReader<std::io::BufReader<std::fs::File>>,
    ) -> Result<BTreeMap<String, BTreeSet<Decoded>>, Box<dyn Error>> {
        let spec = reader.spec();
        let sample_rate = spec.sample_rate as f32;
        let mut adapter = IqAdapter::new(
            IqMode::Carrier {
                carrier_hz: self.carrier_hz,
            },
            sample_rate,
        );
        let mut rx = receive::Differential::new(
            self.map,
            self.symbol_rate,
            sample_rate,
            self.rrc_alpha,
            &[Framing::Il2p(TrailingCrc::Present)],
        );
        let mut unique = BTreeSet::new();
        let mut baseband = Vec::new();
        while let Some(mono) = chunk(reader)? {
            baseband.resize(mono.len(), Default::default());
            let len = adapter.to_iq(&mono, &mut baseband);
            for event in rx.process(&baseband[..len]) {
                if let receive::Event::Decoded { payload, .. } = event {
                    unique.insert(Decoded::parse(&payload));
                }
            }
        }
        Ok(BTreeMap::from([("differential".into(), unique)]))
    }
}

/// The next 1024 samples of `reader`'s channel zero, scaled to +/-1;
/// `None` at the end.
fn chunk(
    reader: &mut WavReader<std::io::BufReader<std::fs::File>>,
) -> Result<Option<Vec<f32>>, Box<dyn Error>> {
    let channels = usize::from(reader.spec().channels);
    let interleaved: Vec<i16> = reader
        .samples::<i16>()
        .take(1024 * channels)
        .collect::<Result<_, _>>()?;
    Ok((!interleaved.is_empty()).then(|| {
        interleaved
            .iter()
            .step_by(channels)
            .map(|&s| f32::from(s) / 32768.0)
            .collect()
    }))
}

fn open(path: &Path) -> Result<WavReader<std::io::BufReader<std::fs::File>>, Box<dyn Error>> {
    let reader = WavReader::open(path)?;
    let spec = reader.spec();
    if spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
        || spec.channels == 0
    {
        return Err("expected 16-bit PCM WAV with at least one channel".into());
    }
    Ok(reader)
}

fn decode(
    path: &Path,
    phase: Option<f32>,
) -> Result<BTreeMap<String, BTreeSet<Decoded>>, Box<dyn Error>> {
    let mut reader = open(path)?;
    let spec = reader.spec();
    let mut specs = afsk_diversity_specs(spec.sample_rate as f32);
    if let Some(phase) = phase {
        for spec in &mut specs {
            spec.timing.phase_correction = phase;
        }
    }
    let mut pipeline = Pipeline::from_specs(&specs, spec.sample_rate as f32);
    let mut paths: Vec<Frames> = (0..pipeline.num_paths()).map(|_| Frames::new()).collect();
    while let Some(mono) = chunk(&mut reader)? {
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

enum Decoder {
    Afsk { phase: Option<f32> },
    Psk(NinoTnc),
}

fn invocation(args: &[String]) -> Result<(&Path, Decoder), Box<dyn Error>> {
    match args {
        [file] => Ok((Path::new(file), Decoder::Afsk { phase: None })),
        [file, flag, phase] if flag == "--phase-correction" => Ok((
            Path::new(file),
            Decoder::Afsk {
                phase: Some(phase_correction(phase)?),
            },
        )),
        [file, flag, modem] if flag == "--modem" => Ok((
            Path::new(file),
            Decoder::Psk(NinoTnc::named(modem).ok_or(USAGE)?),
        )),
        _ => Err(USAGE.into()),
    }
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
    let frames = match decoder {
        Decoder::Afsk { phase } => decode(file, phase)?,
        Decoder::Psk(modem) => modem.decode(&mut open(file)?)?,
    };
    println!("{}", serde_json::to_string(&frames)?);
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
