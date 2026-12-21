// SPDX-License-Identifier: ISC

use serde_json::{Value, json};

fn report() -> Value {
    json!({
        "differential": {"packets_per_class": 1, "mismatches": []},
        "sweep": {"info_bytes": 50, "sync_tolerance": 1, "steps": [
            {"ber": "1.000e-2", "trials": 4, "il2p_test": 2, "timberwolf": 3,
             "il2p_test_only": 0, "timberwolf_only": 1,
             "il2p_test_false": 0, "timberwolf_false": 0}
        ]}
    })
}

fn compare(data: &Value, status: i32, violations: &Value) {
    let verdict =
        testutil::gate::compare(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/il2p.sh"), data);
    assert_eq!(verdict.status, Some(status));
    assert_eq!(verdict.report["blocked"], status != 0);
    assert_eq!(&verdict.report["violations"], violations);
}

#[test]
fn agreeing_coders_pass() {
    compare(&report(), 0, &json!([]));
}

#[test]
fn an_encoding_mismatch_blocks() {
    let mut data = report();
    data["differential"]["mismatches"] = json!([
        {"class": "translatable", "packet": "86a2", "faults": ["encoding"]}
    ]);
    compare(&data, 2, &json!(["mismatch: translatable encoding: 86a2"]));
}

#[test]
fn a_trial_only_il2p_test_decodes_blocks() {
    let mut data = report();
    data["sweep"]["steps"][0]["il2p_test_only"] = json!(1);
    compare(&data, 2, &json!(["ber 1.000e-2: il2p-test alone decoded 1"]));
}

#[test]
fn a_malformed_report_blocks() {
    compare(&json!({}), 2, &json!(["invalid il2p report"]));
}
