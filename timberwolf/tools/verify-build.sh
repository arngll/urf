#!/bin/sh
# verify-build.sh — format, lint, test; emit a single JSON report.
# Exit 0 = clean, exit 2 = blocking issues found.
cd "$(git rev-parse --show-toplevel)" || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
export NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1

tools/lint.sh >/dev/null 2>&1

build_log=$(mktemp) || exit 1
trap 'rm -f "$build_log"' EXIT HUP INT TERM

{
  tools/test-test.sh >"$build_log" 2>&1
  jq -n --argjson status "$?" --rawfile output "$build_log" \
    '{reason:"test_tests",status:$status,report:($output | fromjson? // {error:$output})}'
  tools/lint-test.sh >"$build_log" 2>&1
  jq -n --argjson status "$?" --rawfile output "$build_log" \
    '{reason:"lint_tests",status:$status,report:($output | fromjson? // {error:$output})}'
  tools/coverage-test.sh >"$build_log" 2>&1
  jq -n --argjson status "$?" --rawfile output "$build_log" \
    '{reason:"coverage_tests",status:$status,report:($output | fromjson? // {error:$output})}'
  tools/il2p.sh >"$build_log" 2>&1
  jq -n --argjson status "$?" --rawfile output "$build_log" \
    '{reason:"il2p",status:$status,report:($output | fromjson? // {error:$output})}'
  tools/tla-test.sh >"$build_log" 2>&1
  jq -n --argjson status "$?" --rawfile output "$build_log" \
    '{reason:"tla_tests",status:$status,report:($output | fromjson? // {error:$output})}'
  tools/fuzz-test.sh >"$build_log" 2>&1
  jq -n --argjson status "$?" --rawfile output "$build_log" \
    '{reason:"fuzz_tests",status:$status,report:($output | fromjson? // {error:$output})}'
  tools/tla.sh >"$build_log" 2>&1
  jq -n --argjson status "$?" --rawfile output "$build_log" \
    '{reason:"tla",status:$status,report:($output | fromjson? // {error:$output})}'
  tools/rs.sh >"$build_log" 2>&1
  jq -n --argjson status "$?" --rawfile output "$build_log" \
    '{reason:"rs",status:$status,report:($output | fromjson? // {error:$output})}'
  tools/metrics.sh >"$build_log" 2>&1
  jq -n --argjson status "$?" --rawfile output "$build_log" \
    '{reason:"metrics",status:$status,report:($output | fromjson? // {error:$output})}'
  cargo clippy -q --workspace --all-targets --message-format=json 2>"$build_log"
  workspace=$?
  cargo clippy -q --manifest-path fuzz/Cargo.toml --all-targets --message-format=json 2>>"$build_log"
  fuzz=$?
  jq -n --argjson status "$((workspace | fuzz))" --rawfile error "$build_log" \
    '{reason:"clippy_status",status:$status} + (if $status == 0 then {} else {error:$error} end)'
  cargo nextest run --workspace --message-format libtest-json-plus 2>"$build_log"
  jq -n --argjson status "$?" --rawfile error "$build_log" \
    '{reason:"nextest",status:$status} + (if $status == 0 then {} else {error:$error} end)'
} | jq -s -f tools/verify.jq
