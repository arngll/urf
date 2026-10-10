// SPDX-License-Identifier: ISC

use serde_json::Value;
use std::collections::BTreeSet;
use std::process::Command;

fn run(mode: &str) -> Vec<u8> {
    let output = Command::new("sh")
        .args([
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/channel.sh"),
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
fn matrix_contains_every_modem_framing_and_coding_profile() {
    let report: Value = serde_json::from_slice(&run("--matrix")).unwrap();
    let cases = report["cases"].as_object().unwrap();
    assert_eq!(report["seed"], 42);
    assert_eq!(cases.len(), 1140);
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
        80
    );
    assert_eq!(
        cases.values().filter(|case| case["phase"] == true).count(),
        222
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
        if case["phase"] == true {
            assert!(
                !["afsk1200", "g3ruh9600"].contains(&case["modem"].as_str().unwrap()),
                "{case}"
            );
            assert_eq!(case["frequency_hz"], 0, "{case}");
            assert_eq!(case["drift_ppm"], 0, "{case}");
        } else {
            assert_eq!(case["phase"], false, "{case}");
        }
    }
}

#[test]
fn clean_measurements_are_repeatable_and_recover_all_sent_frames() {
    let first = run("--measure-clean");
    let second = run("--measure-clean");
    assert_eq!(first, second);
    let report: Value = serde_json::from_slice(&first).unwrap();
    let cases = report["cases"].as_object().unwrap();
    assert_eq!(cases.len(), 80);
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
        assert_eq!(sent.len(), 6, "{name}");
        assert_eq!(decoded, sent, "{name}");
    }
}

#[test]
fn full_impairment_measurements_cover_the_matrix_and_repeat_exactly() {
    let matrix: Value = serde_json::from_slice(&run("--matrix")).unwrap();
    let first = run("--measure");
    assert_eq!(first, run("--measure"));
    let report: Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(report["seed"], 42);
    let cases = report["cases"].as_object().unwrap();
    assert_eq!(cases.len(), 1140);
    assert_eq!(
        cases.keys().collect::<Vec<_>>(),
        matrix["cases"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>()
    );
    let expected = [
        "82a0a4a64040609c60868298986103f000a15b5d39b5bf90ae88917925c63f45f38c53b6c508b7716d52671658f9b29a",
        "82a0a4a64040609c60868298986103f001b042b6bcd849e1499e825da45bb463261413875001bfdb4e8428122a0d9bca",
        "82a0a4a64040609c60868298986103f002000ccea0628f70c598314bd383ec133d28065689f706c281a35be8609b92dc",
        "82a0a4a64040609c60868298986103f0032d40c7957350fdf44d0398c58e71cd97aa1727e5a08992baa4b7e74e3be2db",
        "82a0a4a64040e09c60868298986121",
        "82a0a4a64040e09c60868298986141",
    ];
    for (name, case) in cases {
        assert_eq!(case["parameters"], matrix["cases"][name], "{name}");
        assert_eq!(case["sent"], serde_json::json!(expected), "{name}");
        let decoded: BTreeSet<_> = case["decoded"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        assert_eq!(
            decoded.len(),
            case["decoded"].as_array().unwrap().len(),
            "{name}"
        );
        for frame in &decoded {
            assert!(
                expected.contains(frame)
                    || (case["parameters"]["framing"] == "il2p" && frame.len() <= 32),
                "{name}: unknown frame {frame}"
            );
        }
        if case["parameters"]["snr_db"].is_null() {
            assert_eq!(decoded, expected.into_iter().collect(), "{name}");
        }
    }
}

#[test]
fn a_seed_argument_is_reported_and_leaves_clean_cases_alone() {
    let channel = |args: &[&str]| -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_channel"))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let seeded = channel(&["--measure-clean", "--seed", "7"]);
    let unseeded = channel(&["--measure-clean"]);
    assert_eq!(seeded["seed"], 7);
    assert_eq!(unseeded["seed"], 42);
    let unturned = |report: &Value| -> Value {
        report["cases"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, case)| case["parameters"]["phase"] == false)
            .map(|(name, case)| (name.clone(), case.clone()))
            .collect::<serde_json::Map<_, _>>()
            .into()
    };
    assert_eq!(unturned(&seeded), unturned(&unseeded));
    assert_eq!(unturned(&seeded).as_object().unwrap().len(), 43);
}

fn channel(args: &[&str]) -> Result<Value, String> {
    let output = Command::new(env!("CARGO_BIN_EXE_channel"))
        .args(args)
        .output()
        .unwrap();
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(serde_json::from_slice(&output.stdout).unwrap())
}

#[test]
fn every_phase_turns_every_iq_case_and_only_those() {
    let plain = channel(&["--matrix"]).unwrap();
    let turned = channel(&["--every-phase", "--matrix"]).unwrap();
    let plain = plain["cases"].as_object().unwrap();
    let turned = turned["cases"].as_object().unwrap();
    assert_eq!(
        plain.keys().collect::<Vec<_>>(),
        turned.keys().collect::<Vec<_>>()
    );
    for (name, case) in turned {
        let iq = !["afsk1200", "g3ruh9600"].contains(&case["modem"].as_str().unwrap());
        assert_eq!(case["phase"], iq, "{name}");
        let mut unturned = case.clone();
        unturned["phase"] = plain[name]["phase"].clone();
        assert_eq!(unturned, plain[name], "{name}");
    }
}

#[test]
fn a_replayed_recording_measures_as_the_channel_it_recorded() {
    let dir = std::env::temp_dir().join(format!("channel-record-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let dir_arg = dir.to_str().unwrap();
    let args = [
        "--every-phase",
        "--seed",
        "7",
        "--case",
        "qpsk1600/none/il2p/phase/clean",
        "--case",
        "afsk1200/none/hdlc/clean",
        "--measure-clean",
    ];
    let direct = channel(&args).unwrap();
    let recorded = channel(&[&args[..], &["--record", dir_arg]].concat()).unwrap();
    let replayed = channel(&[&args[..], &["--replay", dir_arg]].concat()).unwrap();
    assert_eq!(replayed, direct);
    assert_eq!(direct["cases"].as_object().unwrap().len(), 2);
    let mut undecoded = direct.clone();
    for case in undecoded["cases"].as_object_mut().unwrap().values_mut() {
        case.as_object_mut().unwrap().remove("decoded");
    }
    assert_eq!(recorded, undecoded);
    let iq = std::fs::metadata(dir.join("qpsk1600/none/il2p/phase/clean.iq")).unwrap();
    let real = std::fs::metadata(dir.join("afsk1200/none/hdlc/clean.f32")).unwrap();
    assert_eq!(iq.len() % 8, 0);
    assert_eq!(real.len() % 4, 0);
    assert!(iq.len() > 0 && real.len() > 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_replay_without_its_recording_fails() {
    let dir = std::env::temp_dir().join(format!("channel-none-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(channel(&["--measure-clean", "--replay", dir.to_str().unwrap()]).is_err());
}
