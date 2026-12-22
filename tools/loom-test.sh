#!/bin/sh
# loom-test.sh — specification for tools/loom.sh: a tools/test.sh that
# exits nonzero with no report blocks, and the report says so; a clean
# report of the listed models passes; and a crate is built with the cfgs
# that loom.json lists for it.  It runs this repo's loom.sh and
# inventory.jq on a fixture crate with one loom model, listed in the
# fixture's loom.json under a cfg that the model needs, beside a
# tools/test.sh that prints $REPORT and exits $STATUS.  It then runs them
# on a fixture that does not build, so that its tests cannot be listed.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

unset RUSTFLAGS
fixture=$(mktemp -d) || exit 2
trap 'rm -rf "$fixture"' EXIT HUP INT TERM

mkdir -p "$fixture/src" "$fixture/tools"
cp tools/loom.sh tools/inventory.jq "$fixture/tools/"
printf '#!/bin/sh\nprintf %%s "$REPORT"\nexit "$STATUS"\n' >"$fixture/tools/test.sh"
chmod +x "$fixture/tools/test.sh"
echo '{"fixture": {"cfg": ["fixture_loom"],
  "models": ["fixture model::loom_models::holds"]}}' >"$fixture/tools/loom.json"
cat >"$fixture/Cargo.toml" <<'EOF'
[package]
name = "fixture"
version = "0.0.0"
edition = "2021"

[workspace]
EOF
cat >"$fixture/src/lib.rs" <<'EOF'
mod model {
    #[cfg(fixture_loom)]
    mod loom_models {
        #[test]
        fn holds() {}
    }
}
EOF

run() {
  got=$(STATUS=$1 REPORT=$2 CARGO_TARGET_DIR="$fixture/target" \
    "$fixture/tools/loom.sh" 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    '{status: $status, report: ($got | fromjson? // {error: $got})}'
}
silent=$(run 1 '')
clean=$(run 0 '{"errors": [], "blocked": false, "nextest": {"status": 0},
  "tests": {"passed": 1, "failed": 0, "ignored": 0, "failures": []}}')
echo 'compile_error!("broken");' >>"$fixture/src/lib.rs"
unlisted=$(run 0 '{"errors": [], "blocked": false, "nextest": {"status": 0},
  "tests": {"passed": 1, "failed": 0, "ignored": 0, "failures": []}}')

report=$(jq -nc --argjson silent "$silent" --argjson clean "$clean" \
  --argjson unlisted "$unlisted" '
  def outcome: {status, blocked: .report.blocked, error: .report.crates.fixture.error,
                inventory: .report.inventory};
  [
    {name: "a test.sh that exits nonzero with no report blocks",
     got: ($silent | outcome),
     want: {status: 2, blocked: true,
            error: "tools/test.sh exited 1 with no report",
            inventory: {blocked: true, listed: 1, missing: [], unlisted: [],
                        failed: ["fixture model::loom_models::holds"]}}},
    {name: "a clean report of the listed models, built with their cfg, passes",
     got: ($clean | outcome),
     want: {status: 0, blocked: false, error: null,
            inventory: {blocked: false, listed: 1, missing: [],
                        unlisted: [], failed: []}}},
    {name: "a listing that fails blocks with every listed model missing",
     got: ($unlisted | outcome),
     want: {status: 2, blocked: true, error: null,
            inventory: {blocked: true, listed: 1,
                        missing: ["fixture model::loom_models::holds"],
                        unlisted: [], failed: []}}}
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
