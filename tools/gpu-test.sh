#!/bin/sh
# gpu-test.sh — specification for tools/gpu.sh.  With no adapter, or a
# CPU rasterizer, every shader's test is reported as skipped, not as
# passed, and the check is clean.  On a GPU a clean run passes; a failing
# test, which is named under its shader, blocks, and so does a
# tools/test.sh that prints no report.  A shader without a registered
# test, or a registered test that nextest does not list, blocks whether
# the tests run or not.
# The test runs this repo's gpu.sh and gpu.jq on a fixture: two shaders
# under timberwolf/gpu/src, a tools/gpu.json naming a test for each, a
# tools/test.sh that prints $REPORT and exits $STATUS, and a cargo on
# PATH whose `run` (the adapter probe) prints $ADAPTER and whose
# `nextest list` prints $LISTING.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

fixture=$(mktemp -d) || exit 2
trap 'rm -rf "$fixture"' EXIT HUP INT TERM

mkdir -p "$fixture/tools" "$fixture/bin" "$fixture/timberwolf/gpu/src"
cp tools/gpu.sh tools/gpu.jq "$fixture/tools/"
printf '#!/bin/sh\nprintf %%s "$REPORT"\nexit "$STATUS"\n' >"$fixture/tools/test.sh"
cat >"$fixture/bin/cargo" <<'EOF'
#!/bin/sh
case $1 in
  run) printf '%s\n' "$ADAPTER" ;;
  nextest) printf '%s\n' "$LISTING" ;;
  *) exit 101 ;;
esac
EOF
chmod +x "$fixture/tools/test.sh" "$fixture/bin/cargo"
touch "$fixture/timberwolf/gpu/src/a.wgsl" "$fixture/timberwolf/gpu/src/b.wgsl"
echo '{"timberwolf/gpu/src/a.wgsl": "twgpu a::agrees",
       "timberwolf/gpu/src/b.wgsl": "twgpu b::agrees"}' >"$fixture/tools/gpu.json"

listing() {
  jq -nc --argjson names "$1" '
    {"rust-suites": {"twgpu": {"binary-id": "twgpu",
      testcases: ($names | map({key: ., value: {"filter-match": {status: "matches"}}})
                  | from_entries)}}}'
}
both=$(listing '["a::agrees", "b::agrees"]')
gpu='{"name": "GeForce", "device_type": "DiscreteGpu", "backend": "Vulkan", "gpu": true}'
cpu='{"name": "llvmpipe", "device_type": "Cpu", "backend": "Vulkan", "gpu": false}'
clean='{"errors": [], "blocked": false, "nextest": {"status": 0},
  "tests": {"passed": 2, "failed": 0, "ignored": 0, "failures": []}}'
red='{"errors": [], "blocked": true, "nextest": {"status": 100},
  "tests": {"passed": 1, "failed": 1, "ignored": 0,
            "failures": [{"name": "twgpu::twgpu$b::agrees"}]}}'

# run ADAPTER LISTING STATUS REPORT
run() {
  got=$(ADAPTER=$1 LISTING=$2 STATUS=$3 REPORT=$4 PATH="$fixture/bin:$PATH" \
    "$fixture/tools/gpu.sh" 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    '{status: $status, report: ($got | fromjson? // {error: $got})}'
}
none=$(run null "$both" 0 "$clean")
rasterizer=$(run "$cpu" "$both" 0 "$clean")
passed=$(run "$gpu" "$both" 0 "$clean")
failing=$(run "$gpu" "$both" 2 "$red")
silent=$(run "$gpu" "$both" 1 '')
unlisted=$(run null "$(listing '["a::agrees"]')" 0 "$clean")
touch "$fixture/timberwolf/gpu/src/c.wgsl"
untested=$(run null "$both" 0 "$clean")

report=$(jq -nc --argjson none "$none" --argjson rasterizer "$rasterizer" \
  --argjson passed "$passed" --argjson failing "$failing" --argjson silent "$silent" \
  --argjson unlisted "$unlisted" --argjson untested "$untested" '
  def outcome: {status, result: .report.result, blocked: .report.blocked,
                shaders: (.report.shaders // {} | map_values(.result)),
                problems: .report.problems};
  def each($r): {"timberwolf/gpu/src/a.wgsl": $r, "timberwolf/gpu/src/b.wgsl": $r};
  [
    {name: "with no adapter every test is skipped, not passed, and the gate is clean",
     got: ($none | outcome),
     want: {status: 0, result: "skipped", blocked: false, shaders: each("skipped"),
            problems: []}},
    {name: "a CPU rasterizer is no GPU: every test is skipped",
     got: ($rasterizer | outcome),
     want: {status: 0, result: "skipped", blocked: false, shaders: each("skipped"),
            problems: []}},
    {name: "on a GPU a clean run passes every shader",
     got: ($passed | outcome),
     want: {status: 0, result: "passed", blocked: false, shaders: each("passed"),
            problems: []}},
    {name: "a failing test blocks, named under its shader",
     got: ($failing | outcome),
     want: {status: 2, result: "failed", blocked: true,
            shaders: {"timberwolf/gpu/src/a.wgsl": "passed",
                      "timberwolf/gpu/src/b.wgsl": "failed"},
            problems: []}},
    {name: "a tools/test.sh that makes no report blocks, its tests not run",
     got: ($silent | outcome),
     want: {status: 2, result: "failed", blocked: true, shaders: each("not run"),
            problems: []}},
    {name: "a registered test nextest does not list blocks",
     got: ($unlisted | outcome),
     want: {status: 2, result: "skipped", blocked: true,
            shaders: {"timberwolf/gpu/src/a.wgsl": "skipped",
                      "timberwolf/gpu/src/b.wgsl": "not run"},
            problems: [{shader: "timberwolf/gpu/src/b.wgsl",
                        problem: "no test twgpu b::agrees"}]}},
    {name: "a shader without a registered test blocks",
     got: ($untested | outcome),
     want: {status: 2, result: "skipped", blocked: true, shaders: each("skipped"),
            problems: [{shader: "timberwolf/gpu/src/c.wgsl", problem: "no agreement test"}]}}
  ]
  | map(select(.got != .want) | {name, got, want}) as $failures
  | {cases: length, failed: ($failures | length), failures: $failures,
     blocked: ($failures | length > 0)}')
printf '%s\n' "$report"
if printf '%s' "$report" | jq -e '.blocked' >/dev/null; then exit 2; fi
exit 0
