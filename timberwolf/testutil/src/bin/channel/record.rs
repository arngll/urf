// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};
use twmodem::{channel::Signal, iq::Iq};

fn path(dir: &Path, case: &str, iq: bool) -> PathBuf {
    dir.join(format!("{case}.{}", if iq { "iq" } else { "f32" }))
}

pub(super) fn write(dir: &Path, case: &str, signal: &Signal) -> Result<(), String> {
    let (path, bytes): (PathBuf, Vec<u8>) = match signal {
        Signal::Iq(samples) => (
            path(dir, case, true),
            samples
                .iter()
                .flat_map(|sample| [sample.re, sample.im])
                .flat_map(f32::to_le_bytes)
                .collect(),
        ),
        Signal::Real(samples) => (
            path(dir, case, false),
            samples.iter().copied().flat_map(f32::to_le_bytes).collect(),
        ),
    };
    let parent = path.parent().ok_or("a recording has no directory")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

pub(super) fn read(dir: &Path, case: &str, iq: bool) -> Result<Signal, String> {
    let path = path(dir, case, iq);
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let values: Vec<f32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| f32::from_le_bytes(*word))
        .collect();
    Ok(if iq {
        Signal::Iq(
            values
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[re, im]| Iq::new(re, im))
                .collect(),
        )
    } else {
        Signal::Real(values)
    })
}
