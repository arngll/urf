#!/bin/sh
# rs.sh: differential test of the Reed-Solomon decoder against KK4HEJ's
# rs-test at every error count up to the parity count.  rs-test is built
# from the reference tree and is not vendored; RS_TEST overrides its
# location.  --compare checks a report read from stdin.  Exit 0 = clean,
# 2 = blocked.
set -eu
cd "$(jj root 2>/dev/null || git rev-parse --show-toplevel)" || exit 1

blocked() {
    jq -cn --arg error "$1" '{blocked:true,violations:[$error]}'
    exit 2
}

verdict() {
    if ! jq -c -f tools/rs.jq > "$work/verdict.json"; then
        blocked 'invalid rs report'
    fi
    cat "$work/verdict.json"
    jq -e '.blocked == false' "$work/verdict.json" > /dev/null || exit 2
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT HUP INT TERM
case "${1:-}" in
    --compare) verdict; exit 0 ;;
    '') ;;
    *) blocked 'usage: rs.sh [--compare]' ;;
esac

rs_test=${RS_TEST:-/home/cross/reference/ninocarrillo/rs-test}
seed=${RS_SEED:-0}
runs=${RS_RUNS:-1000}
[ -f "$rs_test/rs/src/rs2.c" ] || blocked "missing rs-test at $rs_test"

if ! cc -O2 -w -I"$rs_test/rs/inc" -o "$work/rs-reference" tools/rs-reference.c \
    "$rs_test/rs/src/gf2.c" "$rs_test/rs/src/rs2.c" 2> "$work/cc.log"; then
    blocked "rs-test build failed: $(cat "$work/cc.log")"
fi
. tools/helper-target.sh
if ! cargo build --release -q -p testutil --bin rs-differential --message-format=json-render-diagnostics \
    > "$work/build.json" 2> "$work/build.log"; then
    blocked "differential build failed: $(cat "$work/build.log")"
fi
differential=$(jq -r 'select(.reason == "compiler-artifact" and .target.name == "rs-differential") | .executable' \
    "$work/build.json")
[ -n "$differential" ] || blocked 'differential build reported no executable'
"$differential" "$work/rs-reference" "$seed" "$runs" > "$work/report.json" \
    || blocked 'differential run failed'
commit=$(cd "$rs_test" && git rev-parse --short HEAD 2>/dev/null || echo unknown)
jq -c --arg commit "$commit" '{rs_test: $commit} + .' "$work/report.json" | verdict
