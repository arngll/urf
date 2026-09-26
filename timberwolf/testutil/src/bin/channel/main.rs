// SPDX-License-Identifier: ISC

mod impairment;
mod matrix;
mod measure;
mod medium;

use serde_json::{Value, json};
use std::collections::BTreeMap;

const USAGE: &str = "usage: channel [--matrix | --measure | --measure-clean] [--seed N]";

/// The mode argument, and the seed `--seed N` gives, 42 without it.
fn arguments() -> Result<(Option<String>, u64), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut seed = 42;
    if let Some(at) = args.iter().position(|arg| arg == "--seed") {
        seed = args.get(at + 1).ok_or(USAGE)?.parse()?;
        args.drain(at..at + 2);
    }
    let mode = args.pop();
    if !args.is_empty() {
        return Err(USAGE.into());
    }
    Ok((mode, seed))
}

/// The report for the mode and seed the arguments name.
fn report() -> Result<Value, Box<dyn std::error::Error>> {
    let (mode, seed) = arguments()?;
    let mode = mode.as_deref();
    let cases: BTreeMap<String, Value> = match mode {
        Some("--matrix") => matrix::cases()
            .into_iter()
            .map(|(name, case)| (name, case.parameters()))
            .collect(),
        None | Some("--measure" | "--measure-clean") => matrix::cases()
            .into_iter()
            .filter(|(_, case)| mode != Some("--measure-clean") || case.snr_db.is_none())
            .map(|(name, case)| measure::run(case, seed).map(|report| (name, report)))
            .collect::<Result<_, _>>()?,
        _ => return Err(USAGE.into()),
    };
    Ok(json!({"seed":seed,"cases":cases}))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", serde_json::to_string(&report()?)?);
    Ok(())
}
