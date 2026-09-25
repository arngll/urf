// SPDX-License-Identifier: MIT

mod impairment;
mod matrix;
mod measure;
mod medium;

use serde_json::{Value, json};
use std::collections::BTreeMap;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mode = std::env::args().nth(1);
    let cases: BTreeMap<String, Value> = match mode.as_deref() {
        Some("--matrix") => matrix::cases()
            .into_iter()
            .map(|(name, case)| (name, case.parameters()))
            .collect(),
        None | Some("--measure" | "--measure-clean") => matrix::cases()
            .into_iter()
            .filter(|(_, case)| mode.as_deref() != Some("--measure-clean") || case.snr_db.is_none())
            .map(|(name, case)| measure::run(case).map(|report| (name, report)))
            .collect::<Result<_, _>>()?,
        _ => return Err("usage: channel [--matrix | --measure | --measure-clean]".into()),
    };
    println!(
        "{}",
        serde_json::to_string(&json!({"seed":42,"cases":cases}))?
    );
    Ok(())
}
