//! Composable DSP pipeline with shared stages and fan-out.
//!
//! Builds a DAG of processing stages where common prefixes are shared.
//! Each unique path through the DAG produces a raw symbol stream.
//! NRZI decoding and frame-level dedup are the caller's responsibility.

// Re-exports of internal types used by the pipeline.
// These modules need to be pub(crate) accessible.
use crate::afsk::clock_recovery::ClockRecovery;
use crate::afsk::correlator::{Correlator, Detector, Powers};
use crate::afsk::decimate::Decimator;
use crate::afsk::emphasis::PreEmphasis;
use crate::afsk::fir::{self, Fir};
use crate::afsk::{BAUD_RATE, Decimation, LOWPASS_CUTOFF, lowpass_taps};
use crate::dc_block::{Agc, DcBlocker};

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
    pub detector: Detector,
    pub space_gain: f32,
    pub lowpass: bool,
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
    let flat = CondSpec {
        dc_block: false,
        agc: false,
        pre_emphasis: false,
    };
    let deemph = CondSpec {
        pre_emphasis: true,
        ..flat.clone()
    };
    vec![
        diversity_path(
            &flat,
            rate,
            1.0,
            (1600, 1800),
            disc(Power, 1.0, false),
            timing(0.07, true),
        ),
        diversity_path(
            &flat,
            rate,
            1.0,
            (1200, 2200),
            disc(Power, 1.0, true),
            timing(0.10, false),
        ),
        diversity_path(
            &flat,
            rate,
            1.0,
            (1600, 1800),
            disc(Power, 1.0, true),
            timing(0.05, false),
        ),
        diversity_path(
            &flat,
            rate,
            1.0,
            (1300, 2100),
            disc(Magnitude, 1.0, true),
            timing(0.17, true),
        ),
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
        diversity_path(
            &flat,
            rate,
            1.25,
            (1300, 2100),
            disc(Power, 1.4, true),
            timing(0.10, true),
        ),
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

fn disc(detector: Detector, space_gain: f32, lowpass: bool) -> DiscSpec {
    DiscSpec {
        detector,
        space_gain,
        lowpass,
    }
}

fn timing(phase_correction: f32, interpolate: bool) -> TimingSpec {
    TimingSpec {
        phase_correction,
        interpolate,
    }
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

/// Compiled pipeline.
pub struct Pipeline {
    groups: Vec<CondGroup>,
    /// Bit accumulator per leaf, indexed by global leaf index.
    bits: Vec<Vec<bool>>,
    /// Total number of leaves.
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
    detector: Detector,
    space_gain: f32,
    lowpass: Option<Fir>,
    leaves: Vec<Leaf>,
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
            disc.process(powers, bits);
        }
    }
}

impl DiscGroup {
    fn new(spec: &DiscSpec, leaves: &[(TimingSpec, usize)], rate: f32) -> Self {
        DiscGroup {
            detector: spec.detector,
            space_gain: spec.space_gain,
            lowpass: spec
                .lowpass
                .then(|| Fir::new(&fir::lowpass(lowpass_taps(rate), LOWPASS_CUTOFF, rate))),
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

    fn process(&mut self, powers: Powers, bits: &mut [Vec<bool>]) {
        let discriminated = self.detector.discriminate(powers, self.space_gain);
        let disc = match &mut self.lowpass {
            Some(lowpass) => lowpass.process(discriminated),
            None => discriminated,
        };
        for leaf in &mut self.leaves {
            if let Some(symbol) = leaf.clock.push_sample(disc) {
                bits[leaf.path].push(symbol);
            }
        }
    }
}

impl Pipeline {
    /// Build from path specifications. Paths with identical conditioning
    /// and correlator settings share those stages.
    pub fn from_specs(specs: &[PathSpec], sample_rate: f32) -> Self {
        let groups: Vec<CondGroup> = grouped(specs.iter().enumerate().map(|(path, s)| {
            (
                s.cond.clone(),
                (s.corr.clone(), (s.disc.clone(), (s.timing.clone(), path))),
            )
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

    /// Number of output paths (leaves).
    pub fn num_paths(&self) -> usize {
        self.num_leaves
    }

    /// Process one chunk of audio. Returns a slice of symbol vectors,
    /// one per path, in spec order.  Symbols are raw mark/space
    /// decisions; NRZI decoding is the caller's responsibility.
    pub fn process(&mut self, samples: &[f32]) -> &[Vec<bool>] {
        // Clear accumulators.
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(pre_emphasis: bool, corr: CorrSpec, disc: DiscSpec, timing: TimingSpec) -> PathSpec {
        PathSpec {
            cond: CondSpec {
                dc_block: false,
                agc: false,
                pre_emphasis,
            },
            corr,
            disc,
            timing,
        }
    }

    fn corr(window_len: usize, (mark_hz, space_hz): (u16, u16)) -> CorrSpec {
        CorrSpec {
            window_len,
            mark_hz,
            space_hz,
        }
    }

    fn power(space_gain: f32, lowpass: bool) -> DiscSpec {
        disc(Detector::Power, space_gain, lowpass)
    }

    fn magnitude(lowpass: bool) -> DiscSpec {
        disc(Detector::Magnitude, 1.0, lowpass)
    }

    fn sampled(phase_correction: f32) -> TimingSpec {
        TimingSpec {
            phase_correction,
            interpolate: false,
        }
    }

    fn interpolated(phase_correction: f32) -> TimingSpec {
        TimingSpec {
            phase_correction,
            interpolate: true,
        }
    }

    #[test]
    fn the_diversity_paths_are_ten_discriminators_on_seven_correlators_after_the_decimating_bandpass()
     {
        assert_eq!(
            afsk_diversity_specs(48000.0),
            [
                path(
                    false,
                    corr(8, (1600, 1800)),
                    power(1.0, false),
                    interpolated(0.07)
                ),
                path(
                    false,
                    corr(8, (1200, 2200)),
                    power(1.0, true),
                    sampled(0.10)
                ),
                path(
                    false,
                    corr(8, (1600, 1800)),
                    power(1.0, true),
                    sampled(0.05)
                ),
                path(
                    false,
                    corr(8, (1300, 2100)),
                    magnitude(true),
                    interpolated(0.17)
                ),
                path(false, corr(8, (1600, 1800)), magnitude(true), sampled(0.30)),
                path(true, corr(8, (1600, 1800)), power(1.0, true), sampled(0.17)),
                path(
                    true,
                    corr(12, (1300, 2100)),
                    power(1.4, false),
                    interpolated(0.17)
                ),
                path(
                    false,
                    corr(10, (1300, 2100)),
                    power(1.4, true),
                    interpolated(0.10)
                ),
                path(
                    true,
                    corr(10, (1300, 2100)),
                    power(1.4, true),
                    interpolated(0.30)
                ),
                path(
                    false,
                    corr(10, (1300, 2100)),
                    power(1.0, false),
                    sampled(0.05)
                ),
            ]
        );
        let pipeline = Pipeline::from_specs(&afsk_diversity_specs(48000.0), 48000.0);
        assert_eq!(correlators(&pipeline), 7);
    }

    #[test]
    fn the_diversity_windows_are_whole_samples_at_the_decimated_rate() {
        let windows = |rate: f32| -> Vec<usize> {
            afsk_diversity_specs(rate)
                .iter()
                .map(|spec| spec.corr.window_len)
                .collect()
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
            path(
                false,
                shared.clone(),
                disc(Detector::Power, 1.0, false),
                sampled(0.1),
            ),
            path(
                false,
                shared.clone(),
                disc(Detector::Magnitude, 1.0, true),
                sampled(0.1),
            ),
            path(
                false,
                shared,
                disc(Detector::Power, 1.4, true),
                interpolated(0.2),
            ),
        ];
        assert_eq!(correlators(&Pipeline::from_specs(&specs, 48000.0)), 1);
    }

    #[test]
    fn each_path_s_symbols_are_those_it_makes_alone_in_spec_order() {
        let specs = [
            path(
                false,
                corr(8, (1200, 2200)),
                disc(Detector::Power, 1.0, false),
                sampled(0.1),
            ),
            path(
                true,
                corr(8, (1600, 1800)),
                disc(Detector::Power, 1.0, true),
                sampled(0.17),
            ),
            path(
                false,
                corr(10, (1300, 2100)),
                disc(Detector::Magnitude, 1.4, true),
                interpolated(0.1),
            ),
            path(
                false,
                corr(8, (1200, 2200)),
                disc(Detector::Power, 1.0, true),
                interpolated(0.3),
            ),
        ];
        let samples: Vec<f32> = (0..9600)
            .map(|i| {
                let t = i as f32 / 48000.0;
                let tone = if (i / 40) % 3 == 0 { 1200.0 } else { 2200.0 };
                (2.0 * std::f32::consts::PI * tone * t).sin()
            })
            .collect();
        let together = Pipeline::from_specs(&specs, 48000.0)
            .process(&samples)
            .to_vec();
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

    #[test]
    fn every_diversity_path_decodes_a_clean_frame_at_each_sample_rate() {
        let frame: Vec<u8> =
            b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0clean frame".to_vec();
        for rate in [
            7200.0, 9600.0, 11025.0, 12000.0, 22050.0, 24000.0, 44100.0, 48000.0,
        ] {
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
            let mut pipeline = Pipeline::from_specs(&afsk_diversity_specs(rate), rate);
            let symbols = pipeline.process(&samples).to_vec();
            for (n, path) in symbols.iter().enumerate() {
                let mut nrzi = crate::nrzi::NrziDecoder::new();
                let mut hdlc = twl2::hdlc::HdlcDecoder::new();
                let mut assembly = [0u8; 512];
                let decoded: Vec<Vec<u8>> = path
                    .iter()
                    .filter_map(|&symbol| {
                        hdlc.push_bit(nrzi.decode(symbol), &mut assembly)
                            .ok()
                            .flatten()
                    })
                    .map(|bytes| bytes.to_vec())
                    .collect();
                assert_eq!(
                    decoded,
                    std::slice::from_ref(&frame),
                    "path {n} at {rate} Hz"
                );
            }
        }
    }

    fn default_cond() -> CondSpec {
        CondSpec {
            dc_block: false,
            agc: false,
            pre_emphasis: false,
        }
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

        // Feed a sine wave (won't decode real frames but tests the plumbing).
        let samples: Vec<f32> = (0..4800)
            .map(|i| (2.0 * std::f32::consts::PI * 1200.0 * i as f32 / 48000.0).sin())
            .collect();

        let output = pipeline.process(&samples);
        assert_eq!(output.len(), 2);

        // Both paths share the correlator — they should produce roughly
        // the same number of bits (different DPLL corrections = slight variation).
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
                cond: CondSpec {
                    dc_block: false,
                    agc: false,
                    pre_emphasis: false,
                },
                corr: corr(8, (1200, 2200)),
                disc: disc(Detector::Power, 1.0, false),
                timing: sampled(0.07),
            },
            PathSpec {
                cond: CondSpec {
                    dc_block: true,
                    agc: false,
                    pre_emphasis: false,
                },
                corr: corr(8, (1200, 2200)),
                disc: disc(Detector::Power, 1.0, false),
                timing: sampled(0.07),
            },
        ];

        let mut pipeline = Pipeline::from_specs(&specs, 48000.0);
        assert_eq!(pipeline.num_paths(), 2);

        let samples = vec![0.5_f32; 4800];
        let output = pipeline.process(&samples);

        // Both produce bits (DC input + correlator = some output).
        // The DC-blocked path should differ since DC is removed.
        assert_eq!(output.len(), 2);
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
