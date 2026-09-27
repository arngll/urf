#!/bin/sh
cd "$(dirname "$0")/.." || exit 1

unset GIT_DIR GIT_WORK_TREE
fixture=$(mktemp -d) || exit 2
trap 'rm -rf "$fixture"' EXIT HUP INT TERM

mkdir -p "$fixture/src" "$fixture/tools" "$fixture/.config"
cp tools/test.sh tools/diagnostics.jq "$fixture/tools/"
sed -e 's/period = "[^"]*"/period = "1s"/' -e 's/terminate-after = [0-9]*/terminate-after = 2/' \
  .config/nextest.toml >"$fixture/.config/nextest.toml"
cat >"$fixture/Cargo.toml" <<'EOF'
[package]
name = "fixture"
version = "0.0.0"
edition = "2021"

[workspace]
EOF
cat >"$fixture/src/lib.rs" <<'EOF'
#[test]
fn a_passes() {}

#[test]
fn b_fails() {
    panic!("b");
}

#[test]
fn c_fails() {
    panic!("c");
}

#[test]
#[ignore]
fn y_hangs() {
    std::thread::sleep(std::time::Duration::from_secs(600));
}

#[test]
#[ignore]
fn z_kills_the_runner() {
    let runner = std::os::unix::process::parent_id().to_string();
    std::process::Command::new("kill").args(["-KILL", &runner]).status().unwrap();
}
EOF
printf '[profile.default]\nfail-fast = "sometimes"\n' >"$fixture/bad.toml"
git -C "$fixture" init -q

run() {
  got=$(cd "$fixture" && timeout 300 env CARGO_TARGET_DIR="$fixture/target" \
    tools/test.sh "$@" 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    '{status: $status, report: ($got | fromjson? // {error: $got})}'
}
red=$(run --workspace --test-threads 1)
none=$(run --workspace -E 'test(=no_such_test)')
rejected=$(run --workspace --config-file bad.toml)
killed=$(run --workspace --test-threads 1 --run-ignored all \
  -E 'test(=a_passes) | test(=z_kills_the_runner)')
hung=$(run --workspace --run-ignored all -E 'test(=y_hangs)')

report=$(jq -nc --argjson red "$red" --argjson none "$none" \
  --argjson rejected "$rejected" --argjson killed "$killed" --argjson hung "$hung" '
  def counts: {status, blocked: .report.blocked,
               passed: .report.tests.passed, failed: .report.tests.failed,
               nextest: .report.nextest.status};
  [
    {name: "a red run counts every test and lists every failure",
     got: ($red | counts + {failures: [.report.tests.failures[]?.name]}),
     want: {status: 2, blocked: true, passed: 1, failed: 2, nextest: 100,
            failures: ["fixture::fixture$b_fails", "fixture::fixture$c_fails"]}},
    {name: "a run names the binaries whose tests it ignored",
     got: ($red | {ignored: .report.tests.ignored, not_run: .report.tests.not_run}),
     want: {ignored: 2, not_run: [{binary: "fixture::fixture", ignored: 2}]}},
    {name: "a filter that matches nothing blocks",
     got: ($none | counts),
     want: {status: 2, blocked: true, passed: 0, failed: 0, nextest: 4}},
    {name: "a nextest config nextest rejects blocks and says why",
     got: ($rejected | counts
           + {why: (.report.nextest.stderr // "" | split("\n")
                    | map(select(length > 0)) | last)}),
     want: {status: 2, blocked: true, passed: 0, failed: 0, nextest: 96,
            why: "  profile.default.fail-fast: invalid type: string \"sometimes\", expected a boolean or { max-fail = ... }"}},
    {name: "a nextest killed partway blocks with its status",
     got: ($killed | counts),
     want: {status: 2, blocked: true, passed: 1, failed: 0, nextest: 137}},
    {name: "a hung test is terminated and named",
     got: ($hung | counts + {failures: [.report.tests.failures[]?.name]}),
     want: {status: 2, blocked: true, passed: 0, failed: 1, nextest: 100,
            failures: ["fixture::fixture$y_hangs"]}}
  ]
  | map(select(.got != .want) | {name, got, want}) as $failures
  | {cases: length, failed: ($failures | length), failures: $failures,
     blocked: ($failures | length > 0)}
  | ., if .blocked then "" | halt_error(2) else empty end
' 2>&1)
status=$?
if printf '%s' "$report" | jq -e 'objects' >/dev/null 2>&1; then
  printf '%s\n' "$report"
  exit $status
fi
jq -nc --arg error "$report" '{blocked: true, error: $error}'
exit 2
