// SPDX-License-Identifier: ISC

use serde_json::{Value, json};
use std::process::Command;

const CASE: &str = "qpsk/hdlc/12";

fn input() -> Value {
    let parameters = json!({"snr_db":12,"frequency_hz":0,"drift_ppm":0,"deemphasis":false});
    json!({
        "baseline":{"seeds":[1,2],"cases":{(CASE):{
            "parameters":parameters,"sent":["01","02"],"minimum":3,"sigma":0}}},
        "current":{"seeds":[1,2],"cases":{(CASE):{
            "parameters":parameters,"sent":["01","02"],"decoded":[["01","02"],["02"]]}}}
    })
}

fn set_case(data: &mut Value, case: &str, minimum: u64, sigma: f64, decoded: Value) {
    let base = data["baseline"]["cases"][CASE].clone();
    let actual = data["current"]["cases"][CASE].clone();
    data["baseline"]["cases"][case] = base;
    data["current"]["cases"][case] = actual;
    data["baseline"]["cases"][case]["minimum"] = json!(minimum);
    data["baseline"]["cases"][case]["sigma"] = json!(sigma);
    data["current"]["cases"][case]["decoded"] = decoded;
}

fn report(data: &Value) -> (Option<i32>, Value) {
    let verdict = testutil::gate::compare(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/channel.sh"),
        data,
    );
    (verdict.status, verdict.report)
}

fn compare(data: &Value, status: i32, violations: &Value) {
    let (code, report) = report(data);
    assert_eq!(code, Some(status));
    assert_eq!(report["blocked"], status != 0);
    assert_eq!(&report["violations"], violations);
}

#[test]
fn identical_channel_measurements_pass() {
    compare(&input(), 0, &json!([]));
}

#[test]
fn the_report_counts_each_case_over_every_seed() {
    let (_, report) = report(&input());
    assert_eq!(report["counts"], json!({(CASE):3}));
}

#[test]
fn the_report_gives_each_case_its_spread_over_the_seeds() {
    let mut data = input();
    for side in ["baseline", "current"] {
        data[side]["seeds"] = json!([1, 2, 3]);
    }
    data["current"]["cases"][CASE]["decoded"] = json!([[], ["01"], ["01", "02"]]);
    let (_, report) = report(&data);
    assert_eq!(report["sigma"], json!({(CASE):1}));
}

#[test]
fn a_loss_at_one_seed_offset_at_another_passes() {
    let mut data = input();
    data["current"]["cases"][CASE]["decoded"] = json!([["01"], ["01", "02"]]);
    compare(&data, 0, &json!([]));
}

const SENT: [&str; 6] = ["0a01", "0a02", "0a03", "0a04", "0a05", "0a06"];

fn every_seed(lost: [usize; 4]) -> Value {
    json!(lost.map(|lost| SENT[lost..].to_vec()))
}

fn wide(minimum: u64, sigma: f64, lost: [usize; 4]) -> Value {
    let parameters = json!({"snr_db":6,"frequency_hz":0,"drift_ppm":0,"deemphasis":false});
    json!({
        "baseline":{"seeds":[1,2,3,4],"cases":{(CASE):{
            "parameters":parameters,"sent":SENT,"minimum":minimum,"sigma":sigma}}},
        "current":{"seeds":[1,2,3,4],"cases":{(CASE):{
            "parameters":parameters,"sent":SENT,"decoded":every_seed(lost)}}}
    })
}

#[test]
fn a_case_with_no_spread_holds_when_it_loses_five() {
    compare(&wide(24, 0.0, [2, 0, 3, 0]), 0, &json!([]));
}

#[test]
fn a_case_with_no_spread_blocks_when_it_loses_six() {
    compare(&wide(24, 0.0, [2, 1, 3, 0]), 2, &json!(["qpsk/hdlc/12: count 18 below 19"]));
}

#[test]
fn a_case_that_never_decoded_holds_at_zero() {
    compare(&wide(0, 0.0, [6, 6, 6, 6]), 0, &json!([]));
}

#[test]
fn a_case_with_no_spread_is_bounded_as_one_whose_seeds_lost_one_frame_once() {
    let mut data = wide(24, 0.0, [0, 6, 0, 0]);
    data["baseline"]["cases"]["qpsk/hdlc/18"] = data["baseline"]["cases"][CASE].clone();
    data["baseline"]["cases"]["qpsk/hdlc/18"]["sigma"] = json!(0.5);
    data["current"]["cases"]["qpsk/hdlc/18"] = data["current"]["cases"][CASE].clone();
    data["current"]["cases"]["qpsk/hdlc/18"]["decoded"] = every_seed([0, 0, 6, 0]);
    compare(
        &data,
        2,
        &json!([
            "qpsk/hdlc/12: count 18 below 19",
            "qpsk/hdlc/18: count 18 below 19",
            "noisy cases: count 18 below 19"
        ]),
    );
}

#[test]
fn a_case_with_spread_keeps_its_own_bound() {
    compare(
        &wide(24, 0.3, [1, 1, 1, 1]),
        2,
        &json!(["qpsk/hdlc/12: count 20 below 21", "noisy cases: count 20 below 21"]),
    );
}

#[test]
fn a_case_with_spread_holds_at_its_own_bound() {
    compare(&wide(24, 0.3, [1, 1, 1, 0]), 0, &json!([]));
}

#[test]
fn a_loss_within_three_sigma_passes() {
    let mut data = input();
    set_case(&mut data, CASE, 4, 0.25, json!([["01", "02"], []]));
    compare(&data, 0, &json!([]));
}

#[test]
fn a_loss_beyond_three_sigma_blocks() {
    let mut data = input();
    set_case(&mut data, CASE, 4, 0.25, json!([["01"], []]));
    compare(&data, 2, &json!(["qpsk/hdlc/12: count 1 below 2", "noisy cases: count 1 below 2"]));
}

#[test]
fn losses_each_within_their_case_block_together() {
    let mut data = input();
    set_case(&mut data, CASE, 4, 0.25, json!([["01", "02"], []]));
    set_case(&mut data, "qpsk/hdlc/6", 4, 0.25, json!([[], ["01", "02"]]));
    compare(&data, 2, &json!(["noisy cases: count 4 below 5"]));
}

#[test]
fn a_gain_in_a_case_with_no_spread_does_not_offset_noisy_losses() {
    let mut data = input();
    set_case(&mut data, CASE, 4, 0.25, json!([["01", "02"], []]));
    set_case(&mut data, "qpsk/hdlc/6", 4, 0.25, json!([[], ["01", "02"]]));
    set_case(&mut data, "qpsk/hdlc/18", 0, 0.0, json!([["01", "02"], ["01", "02"]]));
    compare(&data, 2, &json!(["noisy cases: count 4 below 5"]));
}

#[test]
fn duplicate_decodes_do_not_hide_frame_loss() {
    let mut data = input();
    data["current"]["cases"][CASE]["decoded"] = json!([["01", "01"], ["02"]]);
    let (_, report) = report(&data);
    assert_eq!(report["counts"], json!({(CASE):2}));
}

#[test]
fn wrong_decoded_bytes_block_even_when_count_increases() {
    let mut data = input();
    data["current"]["cases"][CASE]["decoded"] = json!([["01", "02", "ff"], ["02", "ff"]]);
    compare(&data, 2, &json!(["qpsk/hdlc/12: unexpected frame ff"]));
}

#[test]
fn an_allowed_frame_passes_in_its_case() {
    let mut data = input();
    data["current"]["cases"][CASE]["decoded"] = json!([["01", "02", "ff"], ["02"]]);
    data["allowed"] = json!([{"case": CASE, "hex": "ff", "reason": "noise"}]);
    compare(&data, 0, &json!([]));
}

#[test]
fn an_allowed_case_with_a_different_frame_blocks() {
    let mut data = input();
    data["current"]["cases"][CASE]["decoded"] = json!([["01", "02", "fe"], ["02"]]);
    data["allowed"] = json!([{"case": CASE, "hex": "ff", "reason": "noise"}]);
    compare(
        &data,
        2,
        &json!([
            "qpsk/hdlc/12: unexpected frame fe",
            "qpsk/hdlc/12: allowed frame ff no longer decoded"
        ]),
    );
}

#[test]
fn an_allowed_frame_no_longer_decoded_blocks() {
    let mut data = input();
    data["allowed"] = json!([{"case": CASE, "hex": "ff", "reason": "noise"}]);
    compare(&data, 2, &json!(["qpsk/hdlc/12: allowed frame ff no longer decoded"]));
}

#[test]
fn changed_seeds_block() {
    let mut data = input();
    data["current"]["seeds"] = json!([1, 3]);
    compare(&data, 2, &json!(["seeds changed"]));
}

#[test]
fn a_measurement_missing_a_seed_is_malformed() {
    let mut data = input();
    data["current"]["cases"][CASE]["decoded"] = json!([["01", "02"]]);
    compare(&data, 2, &json!(["invalid channel report"]));
}

#[test]
fn a_minimum_above_every_frame_at_every_seed_is_malformed() {
    let mut data = input();
    data["baseline"]["cases"][CASE]["minimum"] = json!(5);
    compare(&data, 2, &json!(["invalid channel report"]));
}

#[test]
fn a_negative_sigma_is_malformed() {
    let mut data = input();
    data["baseline"]["cases"][CASE]["sigma"] = json!(-0.5);
    compare(&data, 2, &json!(["invalid channel report"]));
}

#[test]
fn changed_impairment_blocks() {
    let mut data = input();
    data["current"]["cases"][CASE]["parameters"]["snr_db"] = json!(20);
    compare(&data, 2, &json!(["qpsk/hdlc/12: parameters changed"]));
}

#[test]
fn changed_transmitted_frames_block() {
    let mut data = input();
    data["current"]["cases"][CASE]["sent"] = json!(["01", "03"]);
    compare(&data, 2, &json!(["qpsk/hdlc/12: transmitted frames changed"]));
}

#[test]
fn missing_curve_blocks() {
    let mut data = input();
    data["current"]["cases"] = json!({});
    compare(&data, 2, &json!(["case set changed"]));
}

#[test]
fn malformed_measurement_blocks() {
    let mut data = input();
    data["current"]["cases"][CASE]["decoded"] = json!([["not-hex"], ["02"]]);
    compare(&data, 2, &json!(["invalid channel report"]));
}

#[test]
fn clean_control_must_recover_every_transmitted_frame_at_every_seed() {
    let mut data = input();
    for side in ["baseline", "current"] {
        data[side]["cases"][CASE]["parameters"]["snr_db"] = Value::Null;
    }
    data["baseline"]["cases"][CASE]["minimum"] = json!(0);
    compare(&data, 2, &json!(["qpsk/hdlc/12: clean control recovered 3 of 4"]));
}

#[test]
fn recovered_frames_above_baseline_pass() {
    let mut data = input();
    data["baseline"]["cases"][CASE]["minimum"] = json!(2);
    compare(&data, 0, &json!([]));
}

const IL2P_CASE: &str = "qpsk/il2p/12";

const HEADER_ONLY: &str = "82a466a64040e490628682989061a5";

fn il2p(wrong: Option<u64>, decoded: Value) -> Value {
    let mut data = input();
    for side in ["baseline", "current"] {
        let mut case = data[side]["cases"][CASE].take();
        case["parameters"]["framing"] = json!("il2p");
        data[side]["cases"] = json!({(IL2P_CASE): case});
    }
    if let Some(wrong) = wrong {
        data["baseline"]["cases"][IL2P_CASE]["wrong"] = json!(wrong);
    }
    data["current"]["cases"][IL2P_CASE]["decoded"] = decoded;
    data
}

#[test]
fn a_wrong_header_only_il2p_frame_within_its_baseline_count_passes() {
    let data = il2p(Some(1), json!([["01", "02", HEADER_ONLY], ["02"]]));
    let (code, report) = report(&data);
    assert_eq!(code, Some(0));
    assert_eq!(report["violations"], json!([]));
    assert_eq!(report["wrong"], json!({(IL2P_CASE):1}));
}

#[test]
fn more_wrong_header_only_il2p_frames_than_the_baseline_total_block() {
    let data = il2p(Some(1), json!([["01", "02", HEADER_ONLY], ["02", HEADER_ONLY]]));
    compare(&data, 2, &json!(["wrong header-only frames: total 2 above 1"]));
}

#[test]
fn a_baseline_without_a_wrong_count_allows_no_wrong_header_only_frame() {
    let data = il2p(None, json!([["01", "02", HEADER_ONLY], ["02"]]));
    compare(&data, 2, &json!(["wrong header-only frames: total 1 above 0"]));
}

#[test]
fn a_wrong_il2p_frame_longer_than_a_header_blocks_as_unexpected() {
    let frame = "82a466a64040e490628682989061a503f0";
    let data = il2p(Some(1), json!([["01", "02", frame], ["02"]]));
    compare(&data, 2, &json!([format!("qpsk/il2p/12: unexpected frame {frame}")]));
}

#[test]
fn a_wrong_header_sized_frame_outside_il2p_blocks_as_unexpected() {
    let mut data = input();
    data["current"]["cases"][CASE]["decoded"] = json!([["01", "02", HEADER_ONLY], ["02"]]);
    compare(&data, 2, &json!([format!("qpsk/hdlc/12: unexpected frame {HEADER_ONLY}")]));
}

#[test]
fn a_wrong_frame_does_not_count_toward_its_case() {
    let data = il2p(Some(1), json!([["01", "02", HEADER_ONLY], ["02"]]));
    let (_, report) = report(&data);
    assert_eq!(report["counts"], json!({(IL2P_CASE):3}));
}

#[test]
fn a_wrong_header_only_frame_that_moves_to_a_case_allowed_none_passes() {
    let mut data = il2p(Some(1), json!([["01", "02"], ["02"]]));
    data["baseline"]["cases"]["qpsk/il2p/6"] = data["baseline"]["cases"][IL2P_CASE].clone();
    data["baseline"]["cases"]["qpsk/il2p/6"]["wrong"] = json!(0);
    data["current"]["cases"]["qpsk/il2p/6"] = data["current"]["cases"][IL2P_CASE].clone();
    data["current"]["cases"]["qpsk/il2p/6"]["decoded"] = json!([["01", "02", HEADER_ONLY], ["02"]]);
    compare(&data, 0, &json!([]));
}

const FAKE_CHANNEL: &str = r#"#!/bin/sh
set -eu
seed= record= replay=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --seed) seed=$2; shift ;;
        --record) record=$2; shift ;;
        --replay) replay=$2; shift ;;
    esac
    shift
done
slot=1
until mkdir "$CHANNEL_SLOTS_DIR/$slot" 2>/dev/null; do
    slot=$((slot + 1))
    [ "$slot" -le "$CHANNEL_SLOTS" ] || exit 1
done
sleep 0.05
[ -z "$record" ] || mkdir -p "$record"
[ -z "$replay" ] || [ -d "$replay" ] || exit 1
printf '{"seed":%s,"cases":{"qpsk/il2p/12":{"parameters":{"snr_db":12,"frequency_hz":0,"drift_ppm":0,"deemphasis":false,"framing":"il2p"},"sent":["01","02"],"decoded":%s}}}\n' \
    "$seed" "$CHANNEL_DECODED"
rmdir "$CHANNEL_SLOTS_DIR/$slot"
"#;

struct Fixture {
    root: std::path::PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("channel-gate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["tools", "bin", "slots"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let tools = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools");
        for file in ["channel.sh", "channel.jq", "channel-defs.jq", "helper-target.sh"] {
            std::fs::copy(format!("{tools}/{file}"), root.join("tools").join(file)).unwrap();
        }
        for file in ["channel-allowed.json", "channel-every-phase-allowed.json"] {
            std::fs::write(root.join("tools").join(file), "[]").unwrap();
        }
        let channel = root.join("bin/channel");
        let artifact = json!({"reason":"compiler-artifact","target":{"name":"channel"},
            "executable":channel});
        let fakes = [
            ("channel", FAKE_CHANNEL.to_string()),
            ("cargo", format!("#!/bin/sh\necho '{artifact}'\n")),
            ("jj", "#!/bin/sh\npwd\n".to_string()),
        ];
        for (name, script) in fakes {
            let path = root.join("bin").join(name);
            std::fs::write(&path, script).unwrap();
            let mut permissions = std::fs::metadata(&path).unwrap().permissions();
            std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
            std::fs::set_permissions(&path, permissions).unwrap();
        }
        Fixture { root }
    }

    fn baseline_path(&self, every_phase: bool) -> std::path::PathBuf {
        self.root.join(if every_phase {
            "tools/channel-every-phase-baseline.json"
        } else {
            "tools/channel-baseline.json"
        })
    }

    fn baseline(&self, every_phase: bool) -> Value {
        serde_json::from_slice(&std::fs::read(self.baseline_path(every_phase)).unwrap()).unwrap()
    }

    fn set_baseline(&self, every_phase: bool, wrong: u64) {
        self.write_baseline(every_phase, &measured_baseline(wrong));
    }

    fn write_baseline(&self, every_phase: bool, baseline: &Value) {
        std::fs::write(self.baseline_path(every_phase), baseline.to_string()).unwrap();
    }

    fn run(
        &self,
        args: &[&str],
        jobs: Option<&str>,
        slots: u32,
        decoded: &Value,
    ) -> (Option<i32>, Value) {
        let path =
            format!("{}:{}", self.root.join("bin").display(), std::env::var("PATH").unwrap());
        let mut command = Command::new("sh");
        command
            .arg("tools/channel.sh")
            .args(args)
            .current_dir(&self.root)
            .env("PATH", path)
            .env("CHANNEL_SLOTS_DIR", self.root.join("slots"))
            .env("CHANNEL_SLOTS", slots.to_string())
            .env("CHANNEL_DECODED", decoded.to_string())
            .env_remove("CARGO_LLVM_COV")
            .env_remove("CHANNEL_JOBS");
        if let Some(jobs) = jobs {
            command.env("CHANNEL_JOBS", jobs);
        }
        let output = command.output().unwrap();
        (output.status.code(), serde_json::from_slice(&output.stdout).unwrap())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn measured_baseline(wrong: u64) -> Value {
    il2p_baseline(IL2P_CASE, 40, 0, wrong)
}

fn il2p_baseline(case: &str, minimum: u64, sigma: impl serde::Serialize, wrong: u64) -> Value {
    json!({"seeds":(1..=20).collect::<Vec<_>>(),"cases":{(case):{
        "parameters":{"snr_db":12,"frequency_hz":0,"drift_ppm":0,"deemphasis":false,"framing":"il2p"},
        "sent":["01","02"],"minimum":minimum,"sigma":sigma,"wrong":wrong}}})
}

fn rebaseline_args(every_phase: bool) -> &'static [&'static str] {
    if every_phase { &["--every-phase", "--rebaseline"] } else { &["--rebaseline"] }
}

#[test]
fn a_rebaseline_writes_the_measured_baseline_when_the_compare_blocks() {
    for every_phase in [false, true] {
        let fixture = Fixture::new(&format!("rebaseline-{every_phase}"));
        fixture.set_baseline(every_phase, 0);
        let args: &[&str] =
            if every_phase { &["--every-phase", "--rebaseline"] } else { &["--rebaseline"] };
        let (code, report) = fixture.run(args, None, 8, &json!(["01", "02", HEADER_ONLY]));
        assert_eq!(code, Some(0));
        assert_eq!(report["blocked"], true);
        assert_eq!(report["violations"], json!(["wrong header-only frames: total 20 above 0"]));
        assert_eq!(fixture.baseline(every_phase), measured_baseline(20));
    }
}

#[test]
fn a_rebaseline_keeps_a_minimum_above_the_measured_total() {
    for every_phase in [false, true] {
        let fixture = Fixture::new(&format!("keep-minimum-{every_phase}"));
        fixture.write_baseline(every_phase, &il2p_baseline(IL2P_CASE, 40, 2.5, 3));
        let (code, _) = fixture.run(rebaseline_args(every_phase), None, 8, &json!(["01"]));
        assert_eq!(code, Some(0));
        assert_eq!(fixture.baseline(every_phase), il2p_baseline(IL2P_CASE, 40, 0, 0));
    }
}

#[test]
fn a_rebaseline_raises_a_minimum_below_the_measured_total() {
    for every_phase in [false, true] {
        let fixture = Fixture::new(&format!("raise-minimum-{every_phase}"));
        fixture.write_baseline(every_phase, &il2p_baseline(IL2P_CASE, 25, 2.5, 3));
        let (code, _) =
            fixture.run(rebaseline_args(every_phase), None, 8, &json!(["01", "02", HEADER_ONLY]));
        assert_eq!(code, Some(0));
        assert_eq!(fixture.baseline(every_phase), il2p_baseline(IL2P_CASE, 40, 0, 20));
    }
}

#[test]
fn a_case_new_to_the_baseline_takes_its_measured_minimum() {
    for every_phase in [false, true] {
        let fixture = Fixture::new(&format!("new-case-{every_phase}"));
        fixture.write_baseline(every_phase, &il2p_baseline("qpsk/il2p/6", 40, 0, 0));
        let (code, _) = fixture.run(rebaseline_args(every_phase), None, 8, &json!(["01"]));
        assert_eq!(code, Some(0));
        assert_eq!(fixture.baseline(every_phase), il2p_baseline(IL2P_CASE, 20, 0, 0));
    }
}

#[test]
fn a_rebaseline_with_no_baseline_takes_the_measured_minimum() {
    for every_phase in [false, true] {
        let fixture = Fixture::new(&format!("no-baseline-{every_phase}"));
        let (code, _) = fixture.run(rebaseline_args(every_phase), None, 8, &json!(["01"]));
        assert_eq!(code, Some(0));
        assert_eq!(fixture.baseline(every_phase), il2p_baseline(IL2P_CASE, 20, 0, 0));
    }
}

#[test]
fn a_blocked_check_leaves_the_baseline_alone() {
    let fixture = Fixture::new("check");
    fixture.set_baseline(false, 0);
    let (code, report) = fixture.run(&[], None, 8, &json!(["01", "02", HEADER_ONLY]));
    assert_eq!(code, Some(2));
    assert_eq!(report["blocked"], true);
    assert_eq!(fixture.baseline(false), measured_baseline(0));
}

#[test]
fn the_seeds_run_at_most_eight_at_once_by_default() {
    for (every_phase, args) in [(false, &[][..]), (true, &["--every-phase"][..])] {
        let fixture = Fixture::new(&format!("default-jobs-{every_phase}"));
        fixture.set_baseline(every_phase, 0);
        let (code, report) = fixture.run(args, None, 8, &json!(["01", "02"]));
        assert_eq!(code, Some(0));
        assert_eq!(report["violations"], json!([]));
    }
}

#[test]
fn the_seeds_run_at_most_channel_jobs_at_once() {
    for (every_phase, args) in [(false, &[][..]), (true, &["--every-phase"][..])] {
        let fixture = Fixture::new(&format!("one-job-{every_phase}"));
        fixture.set_baseline(every_phase, 0);
        let (code, report) = fixture.run(args, Some("1"), 1, &json!(["01", "02"]));
        assert_eq!(code, Some(0));
        assert_eq!(report["violations"], json!([]));
    }
}

#[test]
fn a_channel_jobs_that_is_not_a_positive_count_blocks() {
    for (index, jobs) in ["0", "x", "-1"].into_iter().enumerate() {
        let fixture = Fixture::new(&format!("bad-jobs-{index}"));
        fixture.set_baseline(false, 0);
        let (code, report) = fixture.run(&[], Some(jobs), 8, &json!(["01", "02"]));
        assert_eq!(code, Some(2));
        assert_eq!(
            report,
            json!({"blocked":true,"violations":["CHANNEL_JOBS must be a positive count"]})
        );
    }
}

fn kept_minimum(old: &Value, sent: &Value, counted: u64) -> Value {
    let tools = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools");
    let output = Command::new("jq")
        .args(["-L", tools, "-c", "--null-input"])
        .args(["--argjson", "old", &old.to_string()])
        .args(["--argjson", "sent", &sent.to_string()])
        .args(["--argjson", "counted", &counted.to_string()])
        .arg(r#"include "channel-defs"; {sent: $sent} | kept_minimum($old; $counted)"#)
        .output()
        .expect("jq runs");
    serde_json::from_slice(&output.stdout).expect("jq answers a number")
}

#[test]
fn a_rebaseline_keeps_the_higher_minimum_while_the_frames_sent_stay_the_same() {
    let old = json!({"sent":["01","02"],"minimum":4});
    assert_eq!(kept_minimum(&old, &json!(["01", "02"]), 3), json!(4));
    assert_eq!(kept_minimum(&old, &json!(["01", "02"]), 5), json!(5));
}

#[test]
fn a_rebaseline_takes_the_measured_minimum_when_the_frames_sent_change_or_the_case_is_new() {
    let old = json!({"sent":["01","02","03"],"minimum":6});
    assert_eq!(kept_minimum(&old, &json!(["01"]), 2), json!(2));
    assert_eq!(kept_minimum(&Value::Null, &json!(["01"]), 2), json!(2));
}
