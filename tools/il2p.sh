#!/bin/sh
# il2p.sh: differential test of the IL2P coder against KK4HEJ's il2p-test,
# and a bit-error-rate sweep in which timberwolf must decode every packet
# il2p-test decodes.  il2p-test is built from the reference tree and is
# not vendored; IL2P_TEST overrides its location.  --compare checks a
# report read from stdin.  Exit 0 = clean, 2 = blocked.
set -eu
cd "$(jj root 2>/dev/null || git rev-parse --show-toplevel)" || exit 1

blocked() {
    jq -cn --arg error "$1" '{blocked:true,violations:[$error]}'
    exit 2
}

verdict() {
    if ! jq -c -f tools/il2p.jq > "$work/verdict.json"; then
        blocked 'invalid il2p report'
    fi
    cat "$work/verdict.json"
    jq -e '.blocked == false' "$work/verdict.json" > /dev/null || exit 2
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT HUP INT TERM
case "${1:-}" in
    --compare) verdict; exit 0 ;;
    '') ;;
    *) blocked 'usage: il2p.sh [--compare]' ;;
esac

il2p_test=${IL2P_TEST:-/home/cross/reference/ninocarrillo/il2p-test}
seed=${IL2P_SEED:-0}
packets=${IL2P_PACKETS:-1000}
runs=${IL2P_RUNS:-1000}
info=${IL2P_INFO:-50}
[ -f "$il2p_test/src/il2p.c" ] || blocked "missing il2p-test at $il2p_test"

sources=$(find "$il2p_test/src" -name '*.c' ! -name main.c | sort)
# shellcheck disable=SC2086
if ! cc -O2 -w -I"$il2p_test/src" -o "$work/il2p-reference" tools/il2p-reference.c $sources -lm \
    2> "$work/cc.log"; then
    blocked "il2p-test build failed: $(cat "$work/cc.log")"
fi
. tools/helper-target.sh
if ! cargo build --release -q -p testutil --bin il2p-differential --message-format=json-render-diagnostics \
    > "$work/build.json" 2> "$work/build.log"; then
    blocked "differential build failed: $(cat "$work/build.log")"
fi
differential=$(jq -r 'select(.reason == "compiler-artifact" and .target.name == "il2p-differential") | .executable' \
    "$work/build.json")
[ -n "$differential" ] || blocked 'differential build reported no executable'
"$differential" "$work/il2p-reference" "$seed" "$packets" "$runs" "$info" > "$work/report.json" \
    || blocked 'differential run failed'
commit=$(cd "$il2p_test" && git rev-parse --short HEAD 2>/dev/null || echo unknown)
jq -c --arg commit "$commit" '{il2p_test: $commit} + .' "$work/report.json" | verdict
