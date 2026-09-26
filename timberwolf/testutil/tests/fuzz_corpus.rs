// SPDX-License-Identifier: ISC

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Every seed fuzz-corpus writes, by target and file name.
const SEEDS: [&str; 18] = [
    "afsk/burst",
    "chase/frame",
    "config/example",
    "dsss/frame",
    "fx25/frame",
    "g3ruh/burst",
    "hdlc/frame",
    "ieee802154/frame",
    "il2p/frame",
    "il2p/frame-crc",
    "ldpc/tc128-llr",
    "ldpc/tc512",
    "psk/burst",
    "rs/fx25",
    "rs/il2p-header",
    "transmit/frame",
    "turbo/frame",
    "viterbi/frame",
];

/// The files under `root`, as paths relative to it, sorted.
fn files(root: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(root)
        .unwrap()
        .flat_map(|target| fs::read_dir(target.unwrap().path()).unwrap())
        .map(|seed| {
            let path = seed.unwrap().path();
            path.strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    found.sort();
    found
}

#[test]
fn the_corpus_checked_in_is_the_one_fuzz_corpus_writes() {
    let written: PathBuf = std::env::temp_dir().join(format!("fuzz-corpus-{}", std::process::id()));
    let status = Command::new(env!("CARGO_BIN_EXE_fuzz-corpus"))
        .arg(&written)
        .status()
        .unwrap();
    assert!(status.success());
    let checked_in = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fuzz/corpus");
    assert_eq!(files(&written), SEEDS);
    assert_eq!(files(&checked_in), SEEDS);
    for seed in SEEDS {
        assert_eq!(
            fs::read(written.join(seed)).unwrap(),
            fs::read(checked_in.join(seed)).unwrap(),
            "{seed}"
        );
    }
    fs::remove_dir_all(written).unwrap();
}
