// SPDX-License-Identifier: ISC

//! Differential test of timberwolf's Reed-Solomon decoder against KK4HEJ's
//! rs-test.
//!
//! Usage: rs-differential REFERENCE SEED RUNS
//!
//! REFERENCE is tools/rs-reference.c built against rs-test, whose decoder
//! accepts at most 16 parity symbols.  The test covers each IL2P and FX.25
//! code within that limit.  At every error count from zero to the code's
//! parity count, it corrupts RUNS seeded codewords, adding random nonzero
//! errors at that many distinct sent positions, and gives the corrupted
//! block to both decoders.
//!
//! rs-test is given the block from the first sent symbol on.  For IL2P's
//! codes it does the shortening itself.  For FX.25's codes the zero fill is
//! left in place, and a correction inside the fill makes the block fail, as
//! it does in timberwolf's decoder.  The report is JSON on stdout.
//!
//! Design: [RS correction boundary](/docs/timberwolf/design/rs-boundary.md)

use std::error::Error;
use std::ops::Range;

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{Rng, SeedableRng};
use serde_json::{Value, json};
use testutil::coder::Coder;
use twl2::fx25::TAGS;
use twl2::rs::RsCodec;

/// The most parity symbols that rs-test's decoder accepts.
const MAX_PARITY: usize = 16;

/// An RS code as used by one of the protocols.
struct Code {
    name: String,
    parity: usize,
    first_root: u8,
    /// The number of data symbols sent, or `None` for a random count up to
    /// the maximum.
    data: Option<usize>,
    /// Whether the zero fill comes before the data, as in IL2P, or after
    /// it, as in FX.25.
    leading_fill: bool,
}

/// A corrupted block, and the zero-filled positions in it that are not
/// sent.
struct Trial<'a> {
    code: &'a Code,
    fill: Range<usize>,
    received: [u8; 255],
}

/// The result of a decoder: the number of symbols it corrected and the sent
/// block, or `None` if it reports failure.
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
    let fx25 = TAGS.iter().filter(|tag| tag.check_bytes <= MAX_PARITY).map(|tag| Code {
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
        let fill = if code.leading_fill { 0..k - data } else { data..k };
        let mut trial = Trial { code, fill, received: [0; 255] };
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
    /// Returns the first sent position, where the block given to rs-test
    /// starts.
    fn first_sent(&self) -> usize {
        if self.code.leading_fill { self.fill.end } else { 0 }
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
            hex::encode(&self.received[start..])
        ))?;
        let Some(ok) = answer.strip_prefix("ok ") else {
            return Ok(None);
        };
        let (corrected, block) = ok.split_once(' ').ok_or("malformed rs-test answer")?;
        let block = hex::decode(block)?;
        let fill = self.fill.start.saturating_sub(start)..self.fill.end - start;
        Ok(block[fill].iter().all(|&symbol| symbol == 0).then_some((corrected.parse()?, block)))
    }
}

fn describe(outcome: &Outcome) -> String {
    match outcome {
        Some((corrected, block)) => format!("ok {corrected} {}", hex::encode(block)),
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
                    "received": hex::encode(&trial.received[trial.first_sent()..]),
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
