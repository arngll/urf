//! Composable DSP pipeline with shared stages and fan-out.
//!
//! Builds a DAG of processing stages where common prefixes are shared.
//! Each unique path through the DAG produces a raw symbol stream.
//! NRZI decoding and frame-level dedup are the caller's responsibility.

use crate::afsk::bandpass::BiquadBandpass;
use crate::afsk::correlator::{Correlator, Detector, Powers};
use crate::afsk::decimate::Decimator;
use crate::afsk::discriminator;
use crate::afsk::emphasis::PreEmphasis;
use crate::afsk::{BAUD_RATE, Decimation, LOWPASS_CUTOFF, MARK_FREQ, SPACE_FREQ, lowpass_taps};
use crate::clock_recovery::ClockRecovery;
use crate::dc_block::{Agc, DcBlocker};
use crate::filter::{self, Fir, Window};

/// Input conditioning options.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CondSpec {
    pub dc_block: bool,
    pub agc: bool,
    pub pre_emphasis: bool,
}

/// Correlator configuration.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CorrSpec {
    pub window_len: usize,
    pub mark_hz: u16,
    pub space_hz: u16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiscSpec {
    pub discriminator: Discriminator,
    pub lowpass: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Discriminator {
    Correlator { detector: Detector, space_gain: f32 },
    Envelope { q: f32 },
}

/// Timing recovery configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct TimingSpec {
    pub phase_correction: f32,
    pub interpolate: bool,
}

/// Full path from input to output.
#[derive(Debug, Clone, PartialEq)]
pub struct PathSpec {
    pub cond: CondSpec,
    pub corr: CorrSpec,
    pub disc: DiscSpec,
    pub timing: TimingSpec,
}

/// Build the standard AFSK diversity path specs for a given sample rate.
///
/// Ten paths across two conditioning groups (flat, de-emphasized),
/// three correlator widths, and varying phase corrections.
pub fn afsk_diversity_specs(sample_rate: f32) -> Vec<PathSpec> {
    use Detector::{Magnitude, Power};
    let rate = Decimation::for_rate(sample_rate).rate();
    let flat = CondSpec { dc_block: false, agc: false, pre_emphasis: false };
    let deemph = CondSpec { pre_emphasis: true, ..flat.clone() };
    vec![
        diversity_path(&flat, rate, 1.0, (1600, 1800), disc(Power, 1.0, false), timing(0.07, true)),
        diversity_path(&flat, rate, 1.0, (1200, 2200), disc(Power, 1.0, true), timing(0.10, false)),
        diversity_path(&flat, rate, 1.0, (1600, 1800), disc(Power, 1.0, true), timing(0.05, false)),
        afsk_carrier_path(sample_rate),
        diversity_path(
            &flat,
            rate,
            1.0,
            (1600, 1800),
            disc(Magnitude, 1.0, true),
            timing(0.30, false),
        ),
        diversity_path(
            &deemph,
            rate,
            1.0,
            (1600, 1800),
            disc(Power, 1.0, true),
            timing(0.17, false),
        ),
        diversity_path(
            &deemph,
            rate,
            1.5,
            (1300, 2100),
            disc(Power, 1.4, false),
            timing(0.17, true),
        ),
        diversity_path(&flat, rate, 1.25, (1300, 2100), disc(Power, 1.4, true), timing(0.10, true)),
        diversity_path(
            &deemph,
            rate,
            1.25,
            (1300, 2100),
            disc(Power, 1.4, true),
            timing(0.30, true),
        ),
        diversity_path(
            &flat,
            rate,
            1.25,
            (1300, 2100),
            disc(Power, 1.0, false),
            timing(0.05, false),
        ),
    ]
}

pub(crate) fn afsk_carrier_path(sample_rate: f32) -> PathSpec {
    let rate = Decimation::for_rate(sample_rate).rate();
    let flat = CondSpec { dc_block: false, agc: false, pre_emphasis: false };
    diversity_path(
        &flat,
        rate,
        1.0,
        (1300, 2100),
        disc(Detector::Magnitude, 1.0, true),
        timing(0.17, true),
    )
}

pub fn afsk_single_path(sample_rate: f32) -> PathSpec {
    let rate = Decimation::for_rate(sample_rate).rate();
    let flat = CondSpec { dc_block: false, agc: false, pre_emphasis: false };
    diversity_path(
        &flat,
        rate,
        1.0,
        (1200, 2200),
        disc(Detector::Power, 1.0, false),
        timing(0.07, false),
    )
}

fn disc(detector: Detector, space_gain: f32, lowpass: bool) -> DiscSpec {
    DiscSpec { discriminator: Discriminator::Correlator { detector, space_gain }, lowpass }
}

fn timing(phase_correction: f32, interpolate: bool) -> TimingSpec {
    TimingSpec { phase_correction, interpolate }
}

fn diversity_path(
    cond: &CondSpec,
    rate: f32,
    symbols: f32,
    (mark_hz, space_hz): (u16, u16),
    disc: DiscSpec,
    timing: TimingSpec,
) -> PathSpec {
    PathSpec {
        cond: cond.clone(),
        corr: CorrSpec {
            window_len: (symbols * rate / BAUD_RATE).round() as usize,
            mark_hz,
            space_hz,
        },
        disc,
        timing,
    }
}

/// A pipeline built from a set of [`PathSpec`]s.
pub struct Pipeline {
    groups: Vec<CondGroup>,
    /// The symbols recovered on each path, in the order of the path specs.
    bits: Vec<Vec<bool>>,
    /// The number of paths.
    num_leaves: usize,
}

struct CondGroup {
    dc_block: Option<DcBlocker>,
    agc: Option<Agc>,
    pre_emphasis: Option<PreEmphasis>,
    decimator: Decimator,
    corr_groups: Vec<CorrGroup>,
}

struct CorrGroup {
    correlator: Correlator,
    discs: Vec<DiscGroup>,
}

struct DiscGroup {
    front: Front,
    lowpass: Option<Fir>,
    leaves: Vec<Leaf>,
}

enum Front {
    Correlator {
        detector: Detector,
        space_gain: f32,
    },
    Envelope {
        mark: BiquadBandpass,
        space: BiquadBandpass,
        envelopes: discriminator::Discriminator,
    },
}

struct Leaf {
    clock: ClockRecovery,
    path: usize,
}

type Branch = (DiscSpec, (TimingSpec, usize));

fn grouped<K: PartialEq, V>(items: impl IntoIterator<Item = (K, V)>) -> Vec<(K, Vec<V>)> {
    let mut groups: Vec<(K, Vec<V>)> = Vec::new();
    for (key, value) in items {
        match groups.iter_mut().find(|(k, _)| k == &key) {
            Some(entry) => entry.1.push(value),
            None => groups.push((key, vec![value])),
        }
    }
    groups
}

impl CondGroup {
    fn new(cond: &CondSpec, corrs: Vec<(CorrSpec, Branch)>, sample_rate: f32) -> Self {
        let rate = Decimation::for_rate(sample_rate).rate();
        CondGroup {
            dc_block: cond.dc_block.then(|| DcBlocker::new(0.998)),
            agc: cond.agc.then(|| Agc::new(0.5, 100.0, 2000.0)),
            pre_emphasis: cond.pre_emphasis.then(|| PreEmphasis::new(sample_rate)),
            decimator: Decimator::new(sample_rate),
            corr_groups: grouped(corrs)
                .into_iter()
                .map(|(spec, branches)| CorrGroup::new(&spec, branches, rate))
                .collect(),
        }
    }

    fn process(&mut self, sample: f32, bits: &mut [Vec<bool>]) {
        let s1 = match &mut self.dc_block {
            Some(dc) => dc.process(sample),
            None => sample,
        };
        let s2 = match &mut self.agc {
            Some(a) => a.process(s1),
            None => s1,
        };
        let conditioned = match &mut self.pre_emphasis {
            Some(pe) => pe.process(s2),
            None => s2,
        };
        if let Some(decimated) = self.decimator.push(conditioned) {
            for cg in &mut self.corr_groups {
                cg.process(decimated, bits);
            }
        }
    }
}

impl CorrGroup {
    fn new(spec: &CorrSpec, branches: Vec<Branch>, rate: f32) -> Self {
        CorrGroup {
            correlator: Correlator::with_tones(
                rate,
                spec.window_len,
                f32::from(spec.mark_hz),
                f32::from(spec.space_hz),
            ),
            discs: grouped(branches)
                .into_iter()
                .map(|(disc, leaves)| DiscGroup::new(&disc, &leaves, rate))
                .collect(),
        }
    }

    fn process(&mut self, sample: f32, bits: &mut [Vec<bool>]) {
        let powers = self.correlator.powers(sample);
        for disc in &mut self.discs {
            disc.process(sample, powers, bits);
        }
    }
}

impl DiscGroup {
    fn new(spec: &DiscSpec, leaves: &[(TimingSpec, usize)], rate: f32) -> Self {
        DiscGroup {
            front: match spec.discriminator {
                Discriminator::Correlator { detector, space_gain } => {
                    Front::Correlator { detector, space_gain }
                }
                Discriminator::Envelope { q } => Front::Envelope {
                    mark: BiquadBandpass::new(MARK_FREQ, q, rate),
                    space: BiquadBandpass::new(SPACE_FREQ, q, rate),
                    envelopes: discriminator::Discriminator::new(rate),
                },
            },
            lowpass: spec.lowpass.then(|| {
                Fir::new(&filter::lowpass(
                    lowpass_taps(rate),
                    LOWPASS_CUTOFF,
                    rate,
                    Window::Hamming,
                ))
            }),
            leaves: leaves
                .iter()
                .map(|(timing, path)| Leaf {
                    clock: if timing.interpolate {
                        ClockRecovery::interpolating(rate, BAUD_RATE, timing.phase_correction)
                    } else {
                        ClockRecovery::new(rate, BAUD_RATE, timing.phase_correction)
                    },
                    path: *path,
                })
                .collect(),
        }
    }

    fn process(&mut self, sample: f32, powers: Powers, bits: &mut [Vec<bool>]) {
        let discriminated = match &mut self.front {
            Front::Correlator { detector, space_gain } => {
                detector.discriminate(powers, *space_gain)
            }
            Front::Envelope { mark, space, envelopes } => {
                envelopes.decide(mark.process(sample), space.process(sample))
            }
        };
        let disc = match &mut self.lowpass {
            Some(lowpass) => lowpass.process(discriminated),
            None => discriminated,
        };
        for leaf in &mut self.leaves {
            if let Some(decision) = leaf.clock.push_sample(disc) {
                bits[leaf.path].push(decision >= 0.0);
            }
        }
    }
}

impl Pipeline {
    /// Build from path specifications. Paths with identical conditioning
    /// and correlator settings share those stages.
    pub fn from_specs(specs: &[PathSpec], sample_rate: f32) -> Self {
        let groups: Vec<CondGroup> = grouped(specs.iter().enumerate().map(|(path, s)| {
            (s.cond.clone(), (s.corr.clone(), (s.disc.clone(), (s.timing.clone(), path))))
        }))
        .into_iter()
        .map(|(cond, corrs)| CondGroup::new(&cond, corrs, sample_rate))
        .collect();

        Pipeline {
            groups,
            bits: (0..specs.len()).map(|_| Vec::new()).collect(),
            num_leaves: specs.len(),
        }
    }

    /// Number of output paths.
    pub fn num_paths(&self) -> usize {
        self.num_leaves
    }

    /// Process one chunk of audio. Returns a slice of symbol vectors,
    /// one per path, in spec order.  Symbols are raw mark/space
    /// decisions; NRZI decoding is the caller's responsibility.
    pub fn process(&mut self, samples: &[f32]) -> &[Vec<bool>] {
        for v in &mut self.bits {
            v.clear();
        }

        for &sample in samples {
            for group in &mut self.groups {
                group.process(sample, &mut self.bits);
            }
        }

        &self.bits
    }

    pub(crate) fn detects_data(&self, path: usize) -> bool {
        self.groups
            .iter()
            .flat_map(|group| &group.corr_groups)
            .flat_map(|group| &group.discs)
            .flat_map(|group| &group.leaves)
            .any(|leaf| leaf.path == path && leaf.clock.detects_data())
    }

    pub(crate) fn forget_transitions(&mut self) {
        self.groups
            .iter_mut()
            .flat_map(|group| &mut group.corr_groups)
            .flat_map(|group| &mut group.discs)
            .flat_map(|group| &mut group.leaves)
            .for_each(|leaf| leaf.clock.forget_transitions());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(pre_emphasis: bool, corr: CorrSpec, disc: DiscSpec, timing: TimingSpec) -> PathSpec {
        PathSpec {
            cond: CondSpec { dc_block: false, agc: false, pre_emphasis },
            corr,
            disc,
            timing,
        }
    }

    fn corr(window_len: usize, (mark_hz, space_hz): (u16, u16)) -> CorrSpec {
        CorrSpec { window_len, mark_hz, space_hz }
    }

    fn power(space_gain: f32, lowpass: bool) -> DiscSpec {
        disc(Detector::Power, space_gain, lowpass)
    }

    fn magnitude(lowpass: bool) -> DiscSpec {
        disc(Detector::Magnitude, 1.0, lowpass)
    }

    fn sampled(phase_correction: f32) -> TimingSpec {
        TimingSpec { phase_correction, interpolate: false }
    }

    fn interpolated(phase_correction: f32) -> TimingSpec {
        TimingSpec { phase_correction, interpolate: true }
    }

    #[test]
    fn the_diversity_paths_are_ten_discriminators_on_seven_correlators_after_the_decimating_bandpass()
     {
        assert_eq!(
            afsk_diversity_specs(48000.0),
            [
                path(false, corr(8, (1600, 1800)), power(1.0, false), interpolated(0.07)),
                path(false, corr(8, (1200, 2200)), power(1.0, true), sampled(0.10)),
                path(false, corr(8, (1600, 1800)), power(1.0, true), sampled(0.05)),
                path(false, corr(8, (1300, 2100)), magnitude(true), interpolated(0.17)),
                path(false, corr(8, (1600, 1800)), magnitude(true), sampled(0.30)),
                path(true, corr(8, (1600, 1800)), power(1.0, true), sampled(0.17)),
                path(true, corr(12, (1300, 2100)), power(1.4, false), interpolated(0.17)),
                path(false, corr(10, (1300, 2100)), power(1.4, true), interpolated(0.10)),
                path(true, corr(10, (1300, 2100)), power(1.4, true), interpolated(0.30)),
                path(false, corr(10, (1300, 2100)), power(1.0, false), sampled(0.05)),
            ]
        );
        let pipeline = Pipeline::from_specs(&afsk_diversity_specs(48000.0), 48000.0);
        assert_eq!(correlators(&pipeline), 7);
    }

    #[test]
    fn the_carrier_path_is_the_one_symbol_magnitude_correlator_of_the_diversity_paths() {
        assert_eq!(
            afsk_carrier_path(48000.0),
            path(false, corr(8, (1300, 2100)), magnitude(true), interpolated(0.17))
        );
        for rate in [7200.0, 9600.0, 11025.0, 44100.0, 48000.0] {
            assert!(afsk_diversity_specs(rate).contains(&afsk_carrier_path(rate)), "{rate} Hz");
        }
    }

    #[test]
    fn the_diversity_windows_are_whole_samples_at_the_decimated_rate() {
        let windows = |rate: f32| -> Vec<usize> {
            afsk_diversity_specs(rate).iter().map(|spec| spec.corr.window_len).collect()
        };
        assert_eq!(windows(44100.0), [9, 9, 9, 9, 9, 9, 14, 11, 11, 11]);
        assert_eq!(windows(7200.0), [6, 6, 6, 6, 6, 6, 9, 8, 8, 8]);
    }

    fn correlators(pipeline: &Pipeline) -> usize {
        pipeline.groups.iter().map(|g| g.corr_groups.len()).sum()
    }

    #[test]
    fn paths_that_differ_after_the_correlator_share_it() {
        let shared = corr(8, (1200, 2200));
        let specs = [
            path(false, shared.clone(), disc(Detector::Power, 1.0, false), sampled(0.1)),
            path(false, shared.clone(), disc(Detector::Magnitude, 1.0, true), sampled(0.1)),
            path(false, shared, disc(Detector::Power, 1.4, true), interpolated(0.2)),
        ];
        assert_eq!(correlators(&Pipeline::from_specs(&specs, 48000.0)), 1);
    }

    #[test]
    fn each_path_s_symbols_are_those_it_makes_alone_in_spec_order() {
        let specs = [
            path(false, corr(8, (1200, 2200)), disc(Detector::Power, 1.0, false), sampled(0.1)),
            path(true, corr(8, (1600, 1800)), disc(Detector::Power, 1.0, true), sampled(0.17)),
            path(
                false,
                corr(10, (1300, 2100)),
                disc(Detector::Magnitude, 1.4, true),
                interpolated(0.1),
            ),
            path(false, corr(8, (1200, 2200)), disc(Detector::Power, 1.0, true), interpolated(0.3)),
        ];
        let samples: Vec<f32> = (0..9600)
            .map(|i| {
                let t = i as f32 / 48000.0;
                let tone = if (i / 40) % 3 == 0 { 1200.0 } else { 2200.0 };
                (2.0 * std::f32::consts::PI * tone * t).sin()
            })
            .collect();
        let together = Pipeline::from_specs(&specs, 48000.0).process(&samples).to_vec();
        let alone: Vec<Vec<bool>> = specs
            .iter()
            .map(|spec| {
                Pipeline::from_specs(std::slice::from_ref(spec), 48000.0).process(&samples)[0]
                    .clone()
            })
            .collect();
        assert_eq!(together, alone);
    }

    #[test]
    fn the_discriminator_lowpass_spans_2_5_symbols_below_1400_hz() {
        assert_eq!(LOWPASS_CUTOFF, 1400.0);
        assert_eq!(lowpass_taps(9600.0).get(), 20);
        assert_eq!(lowpass_taps(11025.0).get(), 23);
        assert_eq!(lowpass_taps(7200.0).get(), 15);
    }

    const CLEAN_FRAME: &[u8] =
        b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0clean frame";

    fn assert_every_path_decodes_a_clean_frame(specs: &[PathSpec], rate: f32) {
        let frame = CLEAN_FRAME.to_vec();
        let mut buf = [0u8; 256];
        let len = twl2::hdlc_encode::hdlc_encode_bits(&frame, &mut buf).unwrap();
        let bits: Vec<bool> =
            std::iter::repeat_n([false, true, true, true, true, true, true, false], 8)
                .flatten()
                .chain((0..len).map(|i| buf[i / 8] & (0x80 >> (i % 8)) != 0))
                .chain(
                    std::iter::repeat_n([false, true, true, true, true, true, true, false], 4)
                        .flatten(),
                )
                .collect();
        let samples = crate::afsk::tx::Afsk1200Tx::new(rate).encode_bits(&bits);
        let mut pipeline = Pipeline::from_specs(specs, rate);
        let symbols = pipeline.process(&samples).to_vec();
        for (n, path) in symbols.iter().enumerate() {
            let mut nrzi = crate::nrzi::NrziDecoder::new();
            let mut hdlc = twl2::hdlc::HdlcDecoder::new();
            let mut assembly = [0u8; 512];
            let decoded: Vec<Vec<u8>> = path
                .iter()
                .filter_map(|&symbol| {
                    hdlc.push_bit(nrzi.decode(symbol), &mut assembly).ok().flatten()
                })
                .map(|bytes| bytes.to_vec())
                .collect();
            assert_eq!(decoded, std::slice::from_ref(&frame), "path {n} at {rate} Hz");
        }
    }

    #[test]
    fn every_diversity_path_decodes_a_clean_frame_at_each_sample_rate() {
        for rate in [7200.0, 9600.0, 11025.0, 12000.0, 22050.0, 24000.0, 44100.0, 48000.0] {
            assert_every_path_decodes_a_clean_frame(&afsk_diversity_specs(rate), rate);
        }
    }

    #[test]
    fn the_single_path_is_a_one_symbol_power_correlator_sampled_at_0_07() {
        assert_eq!(
            afsk_single_path(48000.0),
            PathSpec {
                cond: CondSpec { dc_block: false, agc: false, pre_emphasis: false },
                corr: CorrSpec { window_len: 8, mark_hz: 1200, space_hz: 2200 },
                disc: DiscSpec {
                    discriminator: Discriminator::Correlator {
                        detector: Detector::Power,
                        space_gain: 1.0
                    },
                    lowpass: false,
                },
                timing: TimingSpec { phase_correction: 0.07, interpolate: false },
            }
        );
        assert_eq!(afsk_single_path(44100.0).corr.window_len, 9);
    }

    #[test]
    fn the_single_path_decodes_a_clean_frame_at_each_sample_rate() {
        for rate in [7200.0, 9600.0, 11025.0, 12000.0, 22050.0, 24000.0, 44100.0, 48000.0] {
            assert_every_path_decodes_a_clean_frame(&[afsk_single_path(rate)], rate);
        }
    }

    #[test]
    fn an_envelope_discriminator_path_decodes_a_clean_frame_at_each_sample_rate() {
        for rate in [7200.0, 9600.0, 11025.0, 12000.0, 22050.0, 24000.0, 44100.0, 48000.0] {
            let specs = [false, true].map(|lowpass| PathSpec {
                disc: DiscSpec { discriminator: Discriminator::Envelope { q: 2.0 }, lowpass },
                ..afsk_single_path(rate)
            });
            assert_every_path_decodes_a_clean_frame(&specs, rate);
        }
    }

    #[test]
    fn a_conditioned_or_faster_single_path_decodes_a_clean_frame() {
        let conditioned = PathSpec {
            cond: CondSpec { dc_block: true, agc: true, pre_emphasis: true },
            ..afsk_single_path(48000.0)
        };
        let faster = PathSpec {
            timing: TimingSpec { phase_correction: 0.5, interpolate: false },
            ..afsk_single_path(48000.0)
        };
        assert_every_path_decodes_a_clean_frame(&[conditioned, faster], 48000.0);
    }

    /// NRZI-decode raw symbols from the demod to recover data bits.
    fn nrzi_decode(symbols: &[bool]) -> Vec<bool> {
        let mut nrzi = crate::nrzi::NrziDecoder::new();
        symbols.iter().map(|&s| nrzi.decode(s)).collect()
    }

    #[test]
    fn demod_all_marks() {
        let mut tx = crate::afsk::tx::Afsk1200Tx::new(48000.0);
        let mut demod = Pipeline::from_specs(&[afsk_single_path(48000.0)], 48000.0);

        // Preamble to let the demod lock.
        let preamble: Vec<bool> = (0..60).map(|i| i % 2 == 0).collect();
        // All marks (1s).
        let payload = vec![true; 30];
        // Postamble.
        let postamble: Vec<bool> = (0..30).map(|i| i % 2 == 0).collect();

        let mut all_bits = preamble;
        all_bits.extend_from_slice(&payload);
        all_bits.extend_from_slice(&postamble);

        let samples = tx.encode_bits(&all_bits);
        let recovered = nrzi_decode(&demod.process(&samples)[0]);

        // The payload (30 consecutive 1s) should appear in the recovered stream.
        let target = vec![true; 20]; // Look for at least 20 consecutive 1s.
        let found = recovered.windows(target.len()).any(|w| w == target.as_slice());

        assert!(
            found,
            "Expected a run of at least 20 consecutive marks in recovered bits.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn demod_alternating_bits() {
        let mut tx = crate::afsk::tx::Afsk1200Tx::new(48000.0);
        let mut demod = Pipeline::from_specs(&[afsk_single_path(48000.0)], 48000.0);

        // Alternating pattern: easy for clock recovery.
        let bits: Vec<bool> = (0..200).map(|i| i % 2 == 0).collect();

        let samples = tx.encode_bits(&bits);
        let recovered = nrzi_decode(&demod.process(&samples)[0]);

        // After lock-in, should see alternating pattern.
        assert!(
            recovered.len() >= 100,
            "Expected at least 100 recovered bits, got {}",
            recovered.len()
        );

        // Count alternating transitions in the stable region.
        let stable = &recovered[20..];
        let transitions: usize = stable.windows(2).filter(|w| w[0] != w[1]).count();
        let ratio = transitions as f32 / (stable.len() - 1) as f32;

        assert!(ratio > 0.85, "Expected mostly alternating pattern, got transition ratio {ratio}");
    }

    fn default_cond() -> CondSpec {
        CondSpec { dc_block: false, agc: false, pre_emphasis: false }
    }

    #[test]
    fn shared_correlator_produces_same_bit_count() {
        let specs = vec![
            PathSpec {
                cond: default_cond(),
                corr: corr(8, (1200, 2200)),
                disc: disc(Detector::Power, 1.0, false),
                timing: sampled(0.07),
            },
            PathSpec {
                cond: default_cond(),
                corr: corr(8, (1200, 2200)),
                disc: disc(Detector::Power, 1.0, false),
                timing: sampled(0.10),
            },
        ];

        let mut pipeline = Pipeline::from_specs(&specs, 48000.0);
        assert_eq!(pipeline.num_paths(), 2);

        // A sine wave does not decode to frames, but every stage processes
        // it.
        let samples: Vec<f32> = (0..4800)
            .map(|i| (2.0 * std::f32::consts::PI * 1200.0 * i as f32 / 48000.0).sin())
            .collect();

        let output = pipeline.process(&samples);
        assert_eq!(output.len(), 2);

        // The paths share a correlator and differ only in their DPLL
        // corrections, so they should produce nearly the same number of
        // bits.
        let diff = (output[0].len() as i32 - output[1].len() as i32).unsigned_abs();
        assert!(
            diff <= 2,
            "Shared-correlator paths should have similar bit counts: {} vs {}",
            output[0].len(),
            output[1].len()
        );
    }

    #[test]
    fn different_conditioning_runs_independently() {
        let specs = vec![
            PathSpec {
                cond: CondSpec { dc_block: false, agc: false, pre_emphasis: false },
                corr: corr(8, (1200, 2200)),
                disc: disc(Detector::Power, 1.0, false),
                timing: sampled(0.07),
            },
            PathSpec {
                cond: CondSpec { dc_block: false, agc: false, pre_emphasis: true },
                corr: corr(8, (1200, 2200)),
                disc: disc(Detector::Power, 1.0, false),
                timing: sampled(0.07),
            },
        ];

        let tone = |frequency: f32, i: usize| {
            (2.0 * std::f32::consts::PI * frequency * i as f32 / 48000.0).sin()
        };
        let samples: Vec<f32> =
            (0..4800).map(|i| tone(1200.0, i) + 0.7 * tone(2200.0, i)).collect();
        let alone = |spec: &PathSpec| {
            Pipeline::from_specs(std::slice::from_ref(spec), 48000.0).process(&samples)[0].clone()
        };

        let mut pipeline = Pipeline::from_specs(&specs, 48000.0);
        let output = pipeline.process(&samples);
        assert_eq!(output, [alone(&specs[0]), alone(&specs[1])]);
        assert_ne!(output[0], output[1]);
    }

    #[test]
    fn three_deep_fan_out() {
        // Same conditioning, same correlator, three timing variants.
        let specs: Vec<PathSpec> = [0.03, 0.07, 0.10]
            .iter()
            .map(|&pc| PathSpec {
                cond: default_cond(),
                corr: corr(8, (1200, 2200)),
                disc: disc(Detector::Power, 1.0, false),
                timing: sampled(pc),
            })
            .collect();

        let pipeline = Pipeline::from_specs(&specs, 48000.0);
        assert_eq!(pipeline.num_paths(), 3);

        // Verify the DAG structure: 1 cond group, 1 corr group, 3 leaves.
        assert_eq!(pipeline.groups.len(), 1);
        assert_eq!(pipeline.groups[0].corr_groups.len(), 1);
        assert_eq!(pipeline.groups[0].corr_groups[0].discs[0].leaves.len(), 3);
    }
}
