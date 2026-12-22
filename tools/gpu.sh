#!/bin/sh
# gpu.sh — the GPU check: every compute shader in timberwolf/gpu agrees
# with its CPU implementation.  tools/gpu.json names, for every .wgsl
# file there, the test that shows it.  Those tests need a GPU, so they
# are #[ignore]d, and this script runs them (tools/test.sh -p twgpu
# --run-ignored only) when twgpu's gpu-adapter binary finds a GPU.  With
# no adapter, or only a CPU rasterizer (llvmpipe, lavapipe), each test is
# reported as skipped, not as passed, and the check does not block on
# them.  A shader without a test, a test that nextest does not list, or a
# failing test blocks.  The comparison is tools/gpu.jq;
# tools/gpu-test.sh specifies it.
#
# The report: {adapter, result: "passed" | "failed" | "skipped",
# shaders: {SHADER: {test, result}}, tests: {TEST: result}, problems,
# blocked}.
# Emits JSON; exit 0 = clean, exit 2 = blocked, exit 1 = the tool failed.
cd "$(dirname "$0")/.." || exit 1

if [ $# -gt 0 ]; then
  jq -nc --arg e "unknown argument $1" '{blocked: true, error: "\($e); usage: tools/gpu.sh"}'
  exit 2
fi

scratch=$(mktemp -d) || exit 1
trap 'rm -rf "$scratch"' EXIT

failed() {
  jq -nc --rawfile error "$scratch/error" '{blocked: true, error: ($error | .[-2000:])}'
  exit "$1"
}

find timberwolf/gpu/src -name '*.wgsl' | sort |
  jq -R -s -c 'split("\n") | map(select(length > 0))' >"$scratch/shaders" || exit 1

cargo run -q -p twgpu --bin gpu-adapter >"$scratch/adapter" 2>"$scratch/error" || failed 1
cargo nextest list -p twgpu --run-ignored only --message-format json \
  >"$scratch/list" 2>"$scratch/error" || failed 2
jq -c '[."rust-suites"[] | .["binary-id"] as $binary | .testcases | to_entries[]
        | select(.value["filter-match"].status == "matches") | "\($binary) \(.key)"]' \
  "$scratch/list" >"$scratch/tests" || exit 1

echo null >"$scratch/report"
if jq -e '.gpu // false' "$scratch/adapter" >/dev/null; then
  tools/test.sh -p twgpu --run-ignored only >"$scratch/run" 2>/dev/null
  jq -s -c 'if length == 1 then .[0] else null end' "$scratch/run" >"$scratch/report" 2>/dev/null ||
    echo null >"$scratch/report"
fi

jq -nc -L tools --slurpfile registry tools/gpu.json --slurpfile shaders "$scratch/shaders" \
  --slurpfile tests "$scratch/tests" --slurpfile adapter "$scratch/adapter" \
  --slurpfile run "$scratch/report" '
  include "gpu";
  check($registry[0]; $shaders[0]; $tests[0]; $adapter[0]; $run[0])
  | ., if .blocked then "" | halt_error(2) else empty end'
