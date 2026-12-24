#!/bin/sh
# test-test.sh — specification for tools/test.sh: a run with failures
# reports every test, not only those that finished before the first
# failure, and names the binaries whose ignored tests it did not run; a
# run in which no test ran or nextest exited nonzero blocks and records
# nextest's status; a hung test is terminated and named; a failing
# doctest blocks; and a run in which every test passes is clean.
# It runs this repo's test.sh and .config/nextest.toml (with the slow
# timeout cut to seconds) on a fixture crate with one passing and two
# failing tests, one thread at a time, and a package interop, whose
# test fails, for nextest.toml's filters to
# match.  It then runs them with a filter that matches nothing, with a
# config that nextest rejects, with an ignored test that kills nextest
# after the passing test, with an ignored test that hangs, with a
# crate beside it whose doctest fails, and over the whole workspace.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

unset GIT_DIR GIT_WORK_TREE
fixture=$(mktemp -d) || exit 2
trap 'rm -rf "$fixture"' EXIT HUP INT TERM
export GIT_CEILING_DIRECTORIES="$fixture"

mkdir -p "$fixture/src" "$fixture/tools" "$fixture/.config" "$fixture/docs/src" \
  "$fixture/interop/src" "$fixture/interop/tests"
cp tools/test.sh tools/test-report.jq tools/diagnostics.jq "$fixture/tools/"
sed -e 's/period = "[^"]*"/period = "1s"/' -e 's/terminate-after = [0-9]*/terminate-after = 2/' \
  .config/nextest.toml >"$fixture/.config/nextest.toml"
cat >"$fixture/Cargo.toml" <<'EOF2'
[package]
name = "fixture"
version = "0.0.0"
edition = "2021"

[workspace]
members = [".", "docs", "interop"]
EOF2
cat >"$fixture/src/lib.rs" <<'EOF2'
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
EOF2
printf '[package]\nname = "interop"\nversion = "0.0.0"\nedition = "2021"\n' \
  >"$fixture/interop/Cargo.toml"
: >"$fixture/interop/src/lib.rs"
cat >"$fixture/interop/tests/linux.rs" <<'EOF2'
#[test]
fn starts_other_programs() {
    panic!("tools/interop.sh runs this");
}
EOF2
printf '[package]\nname = "docs"\nversion = "0.0.0"\nedition = "2021"\n' \
  >"$fixture/docs/Cargo.toml"
cat >"$fixture/docs/src/lib.rs" <<'EOF2'
/// ```
/// assert_eq!(docs::one(), 2);
/// ```
pub fn one() -> u8 {
    1
}
EOF2
printf '[profile.default]\nfail-fast = "sometimes"\n' >"$fixture/bad.toml"
mkdir "$fixture/.jj"

run() {
  got=$(cd "$fixture" && timeout 300 env CARGO_TARGET_DIR="$fixture/target" \
    tools/test.sh "$@" 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    '{status: $status, report: ($got | fromjson? // {error: $got})}'
}
red=$(run -p fixture --test-threads 1)
none=$(run -p fixture -E 'test(=no_such_test)')
rejected=$(run -p fixture --config-file bad.toml)
killed=$(run -p fixture --test-threads 1 --run-ignored all \
  -E 'test(=a_passes) | test(=z_kills_the_runner)')
hung=$(run -p fixture --run-ignored all -E 'test(=y_hangs)')
green=$(run -p fixture -E 'test(=a_passes)')
doctest=$(run -p fixture -p docs -E 'test(=a_passes)')
workspace=$(run --workspace --test-threads 1)

report=$(jq -nc --argjson red "$red" --argjson none "$none" \
  --argjson rejected "$rejected" --argjson killed "$killed" --argjson hung "$hung" \
  --argjson green "$green" --argjson doctest "$doctest" \
  --argjson workspace "$workspace" '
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
            failures: ["fixture::fixture$y_hangs"]}},
    {name: "an ignored test that ran is not counted as ignored",
     got: ($hung | {ignored: .report.tests.ignored, not_run: .report.tests.not_run}),
     want: {ignored: 1, not_run: [{binary: "fixture::fixture", ignored: 1}]}},
    {name: "a green run is clean, its doctests run",
     got: ($green | counts + {doctest: .report.doctest}),
     want: {status: 0, blocked: false, passed: 1, failed: 0, nextest: 0,
            doctest: {status: 0}}},
    {name: "a failing doctest of a crate -p names blocks",
     got: ($doctest | counts + {doctest: .report.doctest.status,
                                says: (.report.doctest.output // "" | test("src/lib.rs - one"))}),
     want: {status: 2, blocked: true, passed: 1, failed: 0, nextest: 0,
            doctest: 101, says: true}},
    {name: "a run of the whole workspace leaves out the tests of the package interop",
     got: ($workspace | counts + {failures: [.report.tests.failures[]?.name],
                                  not_run: .report.tests.not_run}),
     want: {status: 2, blocked: true, passed: 1, failed: 2, nextest: 100,
            failures: ["fixture::fixture$b_fails", "fixture::fixture$c_fails"],
            not_run: [{binary: "fixture::fixture", ignored: 2}]}}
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
