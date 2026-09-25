// SPDX-License-Identifier: MIT

use serde_json::Value;
use std::collections::BTreeSet;
use std::process::Command;

fn run(mode: &str) -> Vec<u8> {
    let output = Command::new("sh")
        .args([
            concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/channel.sh"),
            mode,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    output.stdout
}

#[test]
#[ignore]
fn matrix_contains_every_modem_framing_and_coding_profile() {
    let report: Value = serde_json::from_slice(&run("--matrix")).unwrap();
    let cases = report["cases"].as_object().unwrap();
    assert_eq!(report["seed"], 42);
    assert_eq!(cases.len(), 918);
    let profiles: BTreeSet<_> = cases
        .values()
        .map(|case| {
            (
                case["modem"].as_str().unwrap(),
                case["coding"].as_str().unwrap(),
                case["framing"].as_str().unwrap(),
            )
        })
        .collect();
    let mut expected = BTreeSet::new();
    for modem in ["afsk1200", "g3ruh9600"] {
        for framing in ["hdlc", "fx25", "il2p"] {
            expected.insert((modem, "none", framing));
        }
    }
    for modem in ["qpsk1600", "qpsk16000", "oqpsk1600", "oqpsk16000"] {
        for coding in ["none", "viterbi-k7", "ldpc-tc512"] {
            for framing in ["hdlc", "fx25", "il2p"] {
                expected.insert((modem, coding, framing));
            }
        }
    }
    expected.insert(("oqpsk-dsss16000", "none", "ieee802154"));
    assert_eq!(profiles, expected);
    assert_eq!(
        cases
            .values()
            .filter(|case| case["snr_db"].is_null())
            .count(),
        43
    );
    for case in cases.values() {
        assert!(
            case["snr_db"].is_null()
                || [-6, 0, 6, 12, 18].contains(&case["snr_db"].as_i64().unwrap())
        );
        assert!([-25, 0, 25].contains(&case["frequency_hz"].as_i64().unwrap()));
        assert!([-100, 0, 100].contains(&case["drift_ppm"].as_i64().unwrap()));
        if case["deemphasis"] == true {
            assert_eq!(case["modem"], "afsk1200");
        }
    }
}

#[test]
#[ignore]
fn clean_measurements_are_repeatable_and_recover_all_sent_frames() {
    let first = run("--measure-clean");
    let second = run("--measure-clean");
    assert_eq!(first, second);
    let report: Value = serde_json::from_slice(&first).unwrap();
    let cases = report["cases"].as_object().unwrap();
    assert_eq!(cases.len(), 43);
    for (name, case) in cases {
        let sent: BTreeSet<_> = case["sent"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let decoded: BTreeSet<_> = case["decoded"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(sent.len(), 4, "{name}");
        assert_eq!(decoded, sent, "{name}");
    }
}
