// SPDX-License-Identifier: ISC

//! Differential test of timberwolf's Reed-Solomon decoder against KK4HEJ's
//! rs-test.
//!
//! Usage: rs-differential REFERENCE SEED RUNS
//!
//! REFERENCE is tools/rs-reference.c built against rs-test, whose decoder
//! takes at most 16 parity symbols.  For each IL2P and FX.25 code within
//! that bound, RUNS seeded codewords at each error count from zero to the
//! parity count take that many errors of random nonzero value at distinct
//! sent positions, and both decoders read the corrupted block.  rs-test
//! reads it from the first sent symbol: it shortens IL2P's codes itself and
//! reads FX.25's with the zero fill in place, where a correction fails the
//! block as timberwolf's decoder does.  The report is JSON on stdout.
//!
//! Design: [RS correction boundary](../../../../../docs/timberwolf/design/rs-boundary.md)

use std::error::Error;
use std::ops::Range;

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{RngCore, SeedableRng};
use serde_json::{Value, json};
use testutil::coder::{Coder, hex, unhex};
use twl2::fx25::TAGS;
use twl2::rs::RsCodec;

/// The most parity symbols rs-test's decoder takes.
const MAX_PARITY: usize = 16;

/// An RS code as a protocol sends it.
struct Code {
    name: String,
    parity: usize,
    first_root: u8,
    /// Data symbols sent, or `None` for a random count up to the most.
    data: Option<usize>,
    /// Whether the zero fill leads the data, as in IL2P, or follows it,
    /// as in FX.25.
    leading_fill: bool,
}

/// One corrupted block and its sent positions.
struct Trial<'a> {
    code: &'a Code,
    fill: Range<usize>,
    received: [u8; 255],
}

/// A decoder's answer: the symbols it corrected and the sent block, or
/// `None` when it reports failure.
type Outcome = Option<(usize, Vec<u8>)>;

fn codes() -> Vec<Code> {
    let il2p = [
        Code {
            name: "il2p header".to_owned(),
            parity: 2,
            first_root: 0,
            data: Some(13),
            leading_fill: true,
        },
        Code {
            name: "il2p payload".to_owned(),
            parity: 16,
            first_root: 0,
            data: None,
            leading_fill: true,
        },
    ];
    let fx25 = TAGS
        .iter()
        .filter(|tag| tag.check_bytes <= MAX_PARITY)
        .map(|tag| Code {
            name: format!("fx25 tag {}", tag.tag_num),
            parity: tag.check_bytes,
            first_root: 1,
            data: Some(tag.k_radio),
            leading_fill: false,
        });
    il2p.into_iter().chain(fx25).collect()
}

struct Sampler(ChaCha8Rng);

impl Sampler {
    fn below(&mut self, bound: usize) -> usize {
        (self.0.next_u64() % bound as u64) as usize
    }

    fn trial<'a>(&mut self, code: &'a Code, errors: usize) -> Trial<'a> {
        let k = 255 - code.parity;
        let data = code.data.unwrap_or_else(|| 1 + self.below(k));
        let fill = if code.leading_fill {
            0..k - data
        } else {
            data..k
        };
        let mut trial = Trial {
            code,
            fill,
            received: [0; 255],
        };
        let start = trial.first_sent();
        self.0.fill_bytes(&mut trial.received[start..start + data]);
        let parity = RsCodec::new(code.parity, code.first_root, 1).encode(&trial.received[..k]);
        trial.received[k..].copy_from_slice(&parity);
        let mut sent: Vec<usize> = (0..255).filter(|p| !trial.fill.contains(p)).collect();
        for chosen in 0..errors {
            let swapped = chosen + self.below(sent.len() - chosen);
            sent.swap(chosen, swapped);
            trial.received[sent[chosen]] ^= 1 + self.below(255) as u8;
        }
        trial
    }
}

impl Trial<'_> {
    /// The first sent position: rs-test reads the block from here.
    fn first_sent(&self) -> usize {
        if self.code.leading_fill {
            self.fill.end
        } else {
            0
        }
    }

    fn timberwolf(&self) -> Outcome {
        let mut block = self.received;
        let rs = RsCodec::new(self.code.parity, self.code.first_root, 1);
        let corrected = rs.decode(&mut block, self.fill.clone()).ok()?;
        Some((corrected, block[self.first_sent()..].to_vec()))
    }

    fn rs_test(&self, rs_test: &mut Coder) -> Result<Outcome, Box<dyn Error>> {
        let start = self.first_sent();
        let answer = rs_test.ask(&format!(
            "{} {} {}",
            self.code.first_root,
            self.code.parity,
            hex(&self.received[start..])
        ))?;
        let Some(ok) = answer.strip_prefix("ok ") else {
            return Ok(None);
        };
        let (corrected, block) = ok.split_once(' ').ok_or("malformed rs-test answer")?;
        let block = unhex(block)?;
        let fill = self.fill.start.saturating_sub(start)..self.fill.end - start;
        Ok(block[fill]
            .iter()
            .all(|&symbol| symbol == 0)
            .then_some((corrected.parse()?, block)))
    }
}

fn describe(outcome: &Outcome) -> String {
    match outcome {
        Some((corrected, block)) => format!("ok {corrected} {}", hex(block)),
        None => "err".to_owned(),
    }
}

fn compare(
    rs_test: &mut Coder,
    sampler: &mut Sampler,
    code: &Code,
    runs: usize,
) -> Result<Value, Box<dyn Error>> {
    let mut mismatches = Vec::new();
    for errors in 0..=code.parity {
        for _ in 0..runs {
            let trial = sampler.trial(code, errors);
            let ours = trial.timberwolf();
            let theirs = trial.rs_test(rs_test)?;
            if ours != theirs {
                mismatches.push(json!({
                    "errors": errors,
                    "received": hex(&trial.received[trial.first_sent()..]),
                    "timberwolf": describe(&ours),
                    "rs_test": describe(&theirs),
                }));
            }
        }
    }
    Ok(json!({
        "code": code.name,
        "trials": (code.parity + 1) * runs,
        "mismatches": mismatches,
    }))
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [program, seed, runs] = args.as_slice() else {
        return Err("usage: rs-differential REFERENCE SEED RUNS".into());
    };
    let runs: usize = runs.parse()?;
    let mut rs_test = Coder::spawn(program, &[])?;
    let mut sampler = Sampler(ChaCha8Rng::seed_from_u64(seed.parse()?));
    let codes = codes()
        .iter()
        .map(|code| compare(&mut rs_test, &mut sampler, code, runs))
        .collect::<Result<Vec<_>, _>>()?;
    println!("{}", json!({"runs_per_error_count": runs, "codes": codes}));
    Ok(())
}
