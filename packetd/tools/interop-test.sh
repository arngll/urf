#!/bin/sh
# interop-test.sh — specification for tools/interop.sh: a nextest that
# exits nonzero blocks, and its status is recorded under `nextest`.
# It runs this repo's interop.sh, with LINBPQ_BIN and JNOS2_BIN naming
# stubs, on a fixture crate whose ignored tests are one that passes and
# one that kills nextest after it; then with a nextest config nextest
# rejects.
# No LinBPQ, JNOS2 or ukza is started.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

unset GIT_DIR GIT_WORK_TREE
fixture=$(mktemp -d) || exit 2
trap 'rm -rf "$fixture"' EXIT HUP INT TERM

mkdir -p "$fixture/src" "$fixture/tools" "$fixture/linbpq"
cp tools/interop.sh tools/test-report.jq "$fixture/tools/"
printf '#!/bin/sh\nexit 1\n' >"$fixture/linbpq/linbpq"
chmod +x "$fixture/linbpq/linbpq"
printf '#!/bin/sh\nexit 1\n' >"$fixture/jnos"
chmod +x "$fixture/jnos"
cat >"$fixture/Cargo.toml" <<'EOF'
[package]
name = "fixture"
version = "0.0.0"
edition = "2021"

[workspace]
EOF
cat >"$fixture/src/lib.rs" <<'EOF'
#[test]
#[ignore]
fn a_passes() {}

#[test]
#[ignore]
fn z_kills_the_runner() {
    let runner = std::os::unix::process::parent_id().to_string();
    std::process::Command::new("kill").args(["-KILL", &runner]).status().unwrap();
}
EOF
git -C "$fixture" init -q

run() {
  got=$(cd "$fixture" && LINBPQ_BIN="$fixture/linbpq" JNOS2_BIN="$fixture/jnos" \
    CARGO_TARGET_DIR="$fixture/target" tools/interop.sh 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    '{status: $status, report: ($got | fromjson? // {error: $got})}'
}
killed=$(run)
mkdir "$fixture/.config"
printf '[profile.default]\nfail-fast = "sometimes"\n' >"$fixture/.config/nextest.toml"
rejected=$(run)

report=$(jq -nc --argjson killed "$killed" --argjson rejected "$rejected" '
  def counts: {status, blocked: .report.blocked,
               passed: .report.tests.passed, failed: .report.tests.failed,
               nextest: .report.nextest.status};
  [
    {name: "a nextest killed partway blocks with its status",
     got: ($killed | counts),
     want: {status: 2, blocked: true, passed: 1, failed: 0, nextest: 137}},
    {name: "a nextest config nextest rejects blocks and says why",
     got: ($rejected | counts
           + {why: (.report.nextest.stderr // "" | split("\n")
                    | map(select(length > 0)) | last)}),
     want: {status: 2, blocked: true, passed: 0, failed: 0, nextest: 96,
            why: "  profile.default.fail-fast: invalid type: string \"sometimes\", expected a boolean or { max-fail = ... }"}}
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
