// SPDX-License-Identifier: ISC

mod impairment;
mod matrix;
mod measure;
mod medium;
mod record;

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

const USAGE: &str = "usage: channel [--matrix | --measure | --measure-clean] [--seed N] \
[--every-phase] [--case NAME]... [--record DIR | --replay DIR]";

enum Samples {
    Measured,
    Recorded(PathBuf),
    Replayed(PathBuf),
}

struct Arguments {
    mode: Option<String>,
    seed: u64,
    every_phase: bool,
    only: Vec<String>,
    samples: Samples,
}

fn take(args: &mut Vec<String>, flag: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let Some(at) = args.iter().position(|arg| arg == flag) else {
        return Ok(None);
    };
    let value = args.get(at + 1).ok_or(USAGE)?.clone();
    args.drain(at..at + 2);
    Ok(Some(value))
}

fn samples(args: &mut Vec<String>) -> Result<Samples, Box<dyn std::error::Error>> {
    match (take(args, "--record")?, take(args, "--replay")?) {
        (None, None) => Ok(Samples::Measured),
        (Some(dir), None) => Ok(Samples::Recorded(dir.into())),
        (None, Some(dir)) => Ok(Samples::Replayed(dir.into())),
        (Some(_), Some(_)) => Err(USAGE.into()),
    }
}

/// The mode argument, and the seed `--seed N` gives, 42 without it.
fn arguments() -> Result<Arguments, Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let seed = take(&mut args, "--seed")?.map_or(Ok(42), |seed| seed.parse())?;
    let only = std::iter::from_fn(|| take(&mut args, "--case").transpose())
        .collect::<Result<Vec<_>, _>>()?;
    let samples = samples(&mut args)?;
    let every_phase = args.iter().any(|arg| arg == "--every-phase");
    args.retain(|arg| arg != "--every-phase");
    let mode = args.pop();
    if !args.is_empty() {
        return Err(USAGE.into());
    }
    Ok(Arguments {
        mode,
        seed,
        every_phase,
        only,
        samples,
    })
}

fn case_report(
    name: &str,
    case: matrix::Case,
    seed: u64,
    samples: &Samples,
) -> Result<Value, String> {
    match samples {
        Samples::Measured => measure::run(case, seed),
        Samples::Recorded(dir) => {
            record::write(dir, name, &measure::received(case, seed)?)?;
            Ok(measure::sent(case))
        }
        Samples::Replayed(dir) => {
            measure::measured(case, &record::read(dir, name, case.profile.modem.iq())?)
        }
    }
}

/// The report for the mode and seed the arguments name.
fn report() -> Result<Value, Box<dyn std::error::Error>> {
    let args = arguments()?;
    let mode = args.mode.as_deref();
    let cases = matrix::cases()
        .into_iter()
        .filter(|(name, _)| args.only.is_empty() || args.only.contains(name))
        .map(|(name, case)| {
            (
                name,
                if args.every_phase {
                    case.turned()
                } else {
                    case
                },
            )
        });
    let cases: BTreeMap<String, Value> = match mode {
        Some("--matrix") => cases
            .map(|(name, case)| (name, case.parameters()))
            .collect(),
        None | Some("--measure" | "--measure-clean") => cases
            .filter(|(_, case)| mode != Some("--measure-clean") || case.snr_db.is_none())
            .map(|(name, case)| {
                case_report(&name, case, args.seed, &args.samples).map(|report| (name, report))
            })
            .collect::<Result<_, _>>()?,
        _ => return Err(USAGE.into()),
    };
    Ok(json!({"seed":args.seed,"cases":cases}))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", serde_json::to_string(&report()?)?);
    Ok(())
}
