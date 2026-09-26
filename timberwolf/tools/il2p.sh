#!/bin/sh
# il2p.sh: differential test of the IL2P coder against KK4HEJ's il2p-test,
# and a bit-error-rate sweep in which timberwolf must decode every packet
# il2p-test decodes.  il2p-test is built from the reference tree, never
# vendored; IL2P_TEST overrides its location.  Exit 0 = clean, 2 = blocked.
set -eu
cd "$(dirname "$0")/.."

blocked() {
    jq -cn --arg error "$1" '{blocked:true,violations:[$error]}'
    exit 2
}

il2p_test=${IL2P_TEST:-/home/cross/reference/ninocarrillo/il2p-test}
seed=${IL2P_SEED:-0}
packets=${IL2P_PACKETS:-1000}
runs=${IL2P_RUNS:-1000}
info=${IL2P_INFO:-50}
[ -f "$il2p_test/src/il2p.c" ] || blocked "missing il2p-test at $il2p_test"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT HUP INT TERM
sources=$(find "$il2p_test/src" -name '*.c' ! -name main.c | sort)
# shellcheck disable=SC2086
if ! cc -O2 -w -I"$il2p_test/src" -o "$work/il2p-reference" tools/il2p-reference.c $sources -lm \
    2> "$work/cc.log"; then
    blocked "il2p-test build failed: $(cat "$work/cc.log")"
fi
if ! cargo build --release -q -p testutil --bin il2p-differential --message-format=json-render-diagnostics \
    > "$work/build.json" 2> "$work/build.log"; then
    blocked "differential build failed: $(cat "$work/build.log")"
fi
differential=$(jq -r 'select(.reason == "compiler-artifact" and .target.name == "il2p-differential") | .executable' \
    "$work/build.json")
[ -n "$differential" ] || blocked 'differential build reported no executable'
"$differential" "$work/il2p-reference" "$seed" "$packets" "$runs" "$info" > "$work/report.json" \
    || blocked 'differential run failed'
jq -c --arg commit "$(cd "$il2p_test" && git rev-parse --short HEAD 2>/dev/null || echo unknown)" '
    ([.differential.mismatches[] | "mismatch: \(.class) \(.faults | join(", ")): \(.packet)"]
     + [.sweep.steps[] | select(.il2p_test_only > 0)
        | "ber \(.ber): il2p-test alone decoded \(.il2p_test_only)"]) as $violations
    | {blocked: ($violations | length > 0), violations: $violations, il2p_test: $commit} + .' \
    "$work/report.json" > "$work/verdict.json"
cat "$work/verdict.json"
jq -e '.blocked == false' "$work/verdict.json" > /dev/null || exit 2
