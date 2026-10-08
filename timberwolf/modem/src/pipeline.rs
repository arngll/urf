//! Composable DSP pipeline with shared stages and fan-out.
//!
//! Builds a DAG of processing stages where common prefixes are shared.
//! Each unique path through the DAG produces a raw symbol stream.
//! NRZI decoding and frame-level dedup are the caller's responsibility.

// Re-exports of internal types used by the pipeline.
// These modules need to be pub(crate) accessible.
use crate::afsk::BAUD_RATE;
use crate::afsk::clock_recovery::ClockRecovery;
use crate::afsk::correlator::Correlator;
use crate::afsk::emphasis::PreEmphasis;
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
}

/// Timing recovery configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct TimingSpec {
    pub phase_correction: f32,
}

/// Full path from input to output.
#[derive(Debug, Clone)]
pub struct PathSpec {
    pub cond: CondSpec,
    pub corr: CorrSpec,
    pub timing: TimingSpec,
}

/// Build the standard AFSK diversity path specs for a given sample rate.
///
/// Six paths across two conditioning groups (flat, de-emphasized),
/// three correlator widths, and varying phase corrections.  This is
/// the set that produced 983/~1000 on WA8LMF Track 1.
pub fn afsk_diversity_specs(sample_rate: f32) -> Vec<PathSpec> {
    let window_default = (sample_rate / 1200.0) as usize;
    let window_wide = ((sample_rate / 1200.0) * 1.5) as usize;
    let window_long = ((sample_rate / 1200.0) * 1.25) as usize;

    let flat = CondSpec {
        dc_block: false,
        agc: false,
        pre_emphasis: false,
    };
    let deemph = CondSpec {
        dc_block: false,
        agc: false,
        pre_emphasis: true,
    };

    vec![
        // Flat conditioning, default correlator, two timing corrections.
        PathSpec {
            cond: flat.clone(),
            corr: CorrSpec {
                window_len: window_default,
            },
            timing: TimingSpec {
                phase_correction: 0.07,
            },
        },
        PathSpec {
            cond: flat.clone(),
            corr: CorrSpec {
                window_len: window_default,
            },
            timing: TimingSpec {
                phase_correction: 0.10,
            },
        },
        // Flat, wide correlator.
        PathSpec {
            cond: flat.clone(),
            corr: CorrSpec {
                window_len: window_wide,
            },
            timing: TimingSpec {
                phase_correction: 0.07,
            },
        },
        // Flat, long correlator.
        PathSpec {
            cond: flat.clone(),
            corr: CorrSpec {
                window_len: window_long,
            },
            timing: TimingSpec {
                phase_correction: 0.05,
            },
        },
        // De-emphasized conditioning group.  Of the corrections that hold
        // every path's count on every decode-gate track, the default
        // correlator's 0.10 alone raises the union (timberwolf-z1r.57).
        PathSpec {
            cond: deemph.clone(),
            corr: CorrSpec {
                window_len: window_default,
            },
            timing: TimingSpec {
                phase_correction: 0.10,
            },
        },
        PathSpec {
            cond: deemph.clone(),
            corr: CorrSpec {
                window_len: window_long,
            },
            timing: TimingSpec {
                phase_correction: 0.07,
            },
        },
    ]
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
    corr_groups: Vec<CorrGroup>,
}

struct CorrGroup {
    correlator: Correlator,
    leaves: Vec<Leaf>,
    /// Starting index of this group's leaves in the global bit accumulator.
    leaf_offset: usize,
}

struct Leaf {
    clock: ClockRecovery,
}

impl Pipeline {
    /// Build from path specifications. Paths with identical conditioning
    /// and correlator settings share those stages.
    pub fn from_specs(specs: &[PathSpec], sample_rate: f32) -> Self {
        let mut cond_map: Vec<(CondSpec, Vec<(CorrSpec, TimingSpec)>)> = Vec::new();
        for s in specs {
            if let Some(entry) = cond_map.iter_mut().find(|(k, _)| k == &s.cond) {
                entry.1.push((s.corr.clone(), s.timing.clone()));
            } else {
                cond_map.push((s.cond.clone(), vec![(s.corr.clone(), s.timing.clone())]));
            }
        }

        let mut leaf_idx = 0usize;
        let groups: Vec<CondGroup> = cond_map
            .into_iter()
            .map(|(cond, ct)| {
                let dc_block = cond.dc_block.then(|| DcBlocker::new(0.998));
                let agc = cond.agc.then(|| Agc::new(0.5, 100.0, 2000.0));
                let pre_emphasis = cond.pre_emphasis.then(|| PreEmphasis::new(sample_rate));

                let mut corr_map: Vec<(CorrSpec, Vec<TimingSpec>)> = Vec::new();
                for (cs, ts) in ct {
                    if let Some(entry) = corr_map.iter_mut().find(|(k, _)| k == &cs) {
                        entry.1.push(ts);
                    } else {
                        corr_map.push((cs, vec![ts]));
                    }
                }

                let corr_groups: Vec<CorrGroup> = corr_map
                    .into_iter()
                    .map(|(cs, timings)| {
                        let offset = leaf_idx;
                        let leaves: Vec<Leaf> = timings
                            .into_iter()
                            .map(|ts| {
                                leaf_idx += 1;
                                Leaf {
                                    clock: ClockRecovery::new(
                                        sample_rate,
                                        BAUD_RATE,
                                        ts.phase_correction,
                                    ),
                                }
                            })
                            .collect();
                        CorrGroup {
                            correlator: Correlator::with_window(sample_rate, cs.window_len),
                            leaves,
                            leaf_offset: offset,
                        }
                    })
                    .collect();

                CondGroup {
                    dc_block,
                    agc,
                    pre_emphasis,
                    corr_groups,
                }
            })
            .collect();

        let num_leaves = leaf_idx;
        Pipeline {
            groups,
            bits: (0..num_leaves).map(|_| Vec::new()).collect(),
            num_leaves,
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
                let s1 = match &mut group.dc_block {
                    Some(dc) => dc.process(sample),
                    None => sample,
                };
                let s2 = match &mut group.agc {
                    Some(a) => a.process(s1),
                    None => s1,
                };
                let conditioned = match &mut group.pre_emphasis {
                    Some(pe) => pe.process(s2),
                    None => s2,
                };

                for cg in &mut group.corr_groups {
                    let disc = cg.correlator.process(conditioned);

                    for (i, leaf) in cg.leaves.iter_mut().enumerate() {
                        if let Some(symbol) = leaf.clock.push_sample(disc) {
                            self.bits[cg.leaf_offset + i].push(symbol);
                        }
                    }
                }
            }
        }

        &self.bits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(pre_emphasis: bool, corr: CorrSpec, phase_correction: f32) -> PathSpec {
        PathSpec {
            cond: CondSpec {
                dc_block: false,
                agc: false,
                pre_emphasis,
            },
            corr,
            timing: TimingSpec { phase_correction },
        }
    }

    fn corr(window_len: usize, (mark_hz, space_hz): (u16, u16), lowpass: bool) -> CorrSpec {
        CorrSpec {
            window_len,
            mark_hz,
            space_hz,
            lowpass,
        }
    }

    #[test]
    fn the_diversity_paths_are_six_correlators_after_the_decimating_bandpass() {
        assert_eq!(
            afsk_diversity_specs(48000.0),
            [
                path(false, corr(8, (1200, 2200), false), 0.10),
                path(false, corr(8, (1200, 2200), true), 0.10),
                path(false, corr(8, (1600, 1800), true), 0.05),
                path(false, corr(12, (1300, 2100), true), 0.05),
                path(false, corr(10, (1200, 2200), false), 0.35),
                path(true, corr(8, (1600, 1800), true), 0.15),
            ]
        );
    }

    #[test]
    fn the_diversity_windows_are_whole_samples_at_the_decimated_rate() {
        let windows = |rate: f32| -> Vec<usize> {
            afsk_diversity_specs(rate)
                .iter()
                .map(|spec| spec.corr.window_len)
                .collect()
        };
        assert_eq!(windows(44100.0), [9, 9, 9, 14, 11, 9]);
        assert_eq!(windows(7200.0), [6, 6, 6, 9, 8, 6]);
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
        for rate in [7200.0, 11025.0, 22050.0, 44100.0, 48000.0] {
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
                assert_eq!(decoded, [frame.clone()], "path {n} at {rate} Hz");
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
                corr: corr(8, (1200, 2200), false),
                timing: TimingSpec {
                    phase_correction: 0.07,
                },
            },
            PathSpec {
                cond: default_cond(),
                corr: corr(8, (1200, 2200), false),
                timing: TimingSpec {
                    phase_correction: 0.10,
                },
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
                corr: corr(8, (1200, 2200), false),
                timing: TimingSpec {
                    phase_correction: 0.07,
                },
            },
            PathSpec {
                cond: CondSpec {
                    dc_block: true,
                    agc: false,
                    pre_emphasis: false,
                },
                corr: corr(8, (1200, 2200), false),
                timing: TimingSpec {
                    phase_correction: 0.07,
                },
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
                corr: corr(8, (1200, 2200), false),
                timing: TimingSpec {
                    phase_correction: pc,
                },
            })
            .collect();

        let pipeline = Pipeline::from_specs(&specs, 48000.0);
        assert_eq!(pipeline.num_paths(), 3);

        // Verify the DAG structure: 1 cond group, 1 corr group, 3 leaves.
        assert_eq!(pipeline.groups.len(), 1);
        assert_eq!(pipeline.groups[0].corr_groups.len(), 1);
        assert_eq!(pipeline.groups[0].corr_groups[0].leaves.len(), 3);
    }
}
