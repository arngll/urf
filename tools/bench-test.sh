#!/bin/sh
# bench-test.sh — specification for tools/bench.jq: the real-time
# margin it reads from criterion's files, and when a margin blocks.
# Each case states the exact outcome for the criterion files in
# tools/testdata/bench/realtime.  In them afsk1200 processes two seconds
# of signal in 19 to 21 ms (a margin of 100, from 95.24 to 105.26), and
# g3ruh9600 one second in 9.5 to 10.5 ms (the same margin).  It does not
# run cargo.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

benches=$(for dir in tools/testdata/bench/realtime/*/*/new; do
  jq -nc --slurpfile b "$dir/benchmark.json" --slurpfile e "$dir/estimates.json" \
    '{benchmark: $b[0], estimates: $e[0]}'
done | jq -sc .) || exit 2

pure=$(jq -nc -L tools --argjson benches "$benches" '
  include "bench";
  ($benches | map(margin)) as $measured
  | def here($margins): {prithvi: {cpu: "Ryzen", margins: $margins}};
  def held($margins): check($measured; here($margins); "prithvi"; "Ryzen");
  [
    {name: "a margin is the seconds of signal over the mean time, bounded by its interval",
     got: ($measured | map(map_values(if type == "number" then round2 else . end))),
     want: [{name: "afsk1200", margin: 100, low: 95.24, high: 105.26},
            {name: "g3ruh9600", margin: 100, low: 95.24, high: 105.26}]},

    {name: "margins within 10% of their baseline hold",
     got: held({afsk1200: 110, g3ruh9600: 100}) | {blocked, regressed},
     want: {blocked: false, regressed: []}},

    {name: "a margin whose interval reaches 90% of its baseline holds, though its estimate is below",
     got: held({afsk1200: 115, g3ruh9600: 100}) | {blocked, regressed},
     want: {blocked: false, regressed: []}},

    {name: "a margin whose whole interval is more than 10% below its baseline blocks",
     got: held({afsk1200: 120, g3ruh9600: 100}) | {blocked, regressed},
     want: {blocked: true,
            regressed: [{name: "afsk1200", baseline: 120, margin: 100, high: 105.26}]}},

    {name: "a receiver in the baseline that did not run blocks",
     got: held({afsk1200: 100, g3ruh9600: 100, psk: 3}) | {blocked, missing, unlisted},
     want: {blocked: true, missing: ["psk"], unlisted: []}},

    {name: "a receiver that ran and is not in the baseline blocks",
     got: held({afsk1200: 100}) | {blocked, missing, unlisted},
     want: {blocked: true, missing: [], unlisted: ["g3ruh9600"]}},

    {name: "a machine with no baseline blocks and says so",
     got: check($measured; here({afsk1200: 100, g3ruh9600: 100}); "other"; "Ryzen")
          | {blocked, problem},
     want: {blocked: true,
            problem: "no baseline for other; record one with tools/bench.sh --rebaseline"}},

    {name: "a baseline recorded on another CPU blocks and says so",
     got: check($measured; here({afsk1200: 100, g3ruh9600: 100}); "prithvi"; "Xeon")
          | {blocked, problem},
     want: {blocked: true,
            problem: "the baseline for prithvi was recorded on Ryzen; record one with tools/bench.sh --rebaseline"}},

    {name: "rebaselining records this machine, with the conditions it was measured in, and keeps the others",
     got: rebaseline($measured; {other: {cpu: "Xeon", margins: {afsk1200: 7}}}; "prithvi"; "Ryzen";
                     {core: 6, governor: "powersave"}),
     want: {other: {cpu: "Xeon", margins: {afsk1200: 7}},
            prithvi: {cpu: "Ryzen", conditions: {core: 6, governor: "powersave"},
                      margins: {afsk1200: 100, g3ruh9600: 100}}}},

    {name: "the median of an odd count is the middle value",
     got: ([4300, 4100, 4500] | median), want: 4300},

    {name: "the median of an even count is the mean of the middle two",
     got: ([4, 1, 3, 2] | median), want: 2.5},

    {name: "no samples have no median",
     got: ([] | median), want: null},

    {name: "a cool, idle machine is measured",
     got: ({load: {before: 0.5}, temperature: {sensor: "k10temp Tctl", before: 65}} | refusal(1; 70)),
     want: null},

    {name: "a load above its bound refuses",
     got: ({load: {before: 2.5}, temperature: {sensor: "k10temp Tctl", before: 65}} | refusal(1; 70)),
     want: "too busy to measure: load 2.5 is above 1"},

    {name: "a temperature above its bound refuses",
     got: ({load: {before: 0.5}, temperature: {sensor: "k10temp Tctl", before: 75}} | refusal(1; 70)),
     want: "too hot to measure: k10temp Tctl 75 C is above 70 C"},

    {name: "a machine with no temperature sensor is not refused for heat",
     got: ({load: {before: 0.5}, temperature: null} | refusal(1; 70)),
     want: null}
  ]
' 2>&1) || { jq -nc --arg error "$pure" '{blocked: true, error: $error}'; exit 2; }

f=$(mktemp -d) || exit 2
trap 'rm -rf "$f"' EXIT HUP INT TERM
export GIT_CEILING_DIRECTORIES="$f"
mkdir -p "$f/tools" "$f/bin" "$f/proc" || exit 2
cp tools/bench.sh tools/bench.jq "$f/tools/" || exit 2
cp -r tools/testdata/bench "$f/criterion" || exit 2

cat >"$f/bin/cargo" <<'EOF'
#!/bin/sh
echo "cargo $*" >>"$FIXTURE/calls"
case " $* " in
  *" --no-run "*) ;;
  *) mkdir -p "$CARGO_TARGET_DIR/criterion"
     cp -r "$FIXTURE/criterion/realtime" "$CARGO_TARGET_DIR/criterion/"
     [ -z "$TCTL_AFTER" ] || echo "$TCTL_AFTER" >"$TCTL_INPUT"
     echo "1.10 0.80 0.50 2/400 1234" >"$FIXTURE/proc/loadavg" ;;
esac
EOF
cat >"$f/bin/taskset" <<'EOF'
#!/bin/sh
printf 'taskset %s %s ' "$1" "$2" >>"$FIXTURE/calls"
shift 2
exec "$@"
EOF
chmod +x "$f/bin/cargo" "$f/bin/taskset"

cpus() {
  sys=$(mktemp -d "$f/sys.XXXXXX") || exit 2
  i=0
  for r in $1; do
    d="$sys/devices/system/cpu/cpu$i/cpufreq"
    mkdir -p "$d"
    [ "$r" = - ] || echo "$r" >"$d/amd_pstate_prefcore_ranking"
    echo powersave >"$d/scaling_governor"
    echo balance_performance >"$d/energy_performance_preference"
    echo 4300000 >"$d/scaling_cur_freq"
    i=$((i + 1))
  done
  i=0
  for m in $2; do
    [ "$m" = - ] || echo "$m" >"$sys/devices/system/cpu/cpu$i/cpufreq/cpuinfo_max_freq"
    i=$((i + 1))
  done
  [ "$3" != unsensed ] || return 0
  mkdir -p "$sys/class/hwmon/hwmon0" "$sys/class/hwmon/hwmon1"
  echo nvme >"$sys/class/hwmon/hwmon0/name"
  echo Composite >"$sys/class/hwmon/hwmon0/temp1_label"
  echo 40000 >"$sys/class/hwmon/hwmon0/temp1_input"
  echo k10temp >"$sys/class/hwmon/hwmon1/name"
  echo Tccd1 >"$sys/class/hwmon/hwmon1/temp3_label"
  echo 55000 >"$sys/class/hwmon/hwmon1/temp3_input"
  echo Tctl >"$sys/class/hwmon/hwmon1/temp1_label"
  echo 60000 >"$sys/class/hwmon/hwmon1/temp1_input"
}

drive() {
  : >"$f/calls"
  echo "$LOAD 0.40 0.30 1/400 1234" >"$f/proc/loadavg"
  printf 'model name\t: Ryzen\n' >"$f/proc/cpuinfo"
  echo '{"fixture": {"cpu": "Ryzen", "margins": {"afsk1200": 100, "g3ruh9600": 100}}}' \
    >"$f/tools/bench-baseline.json"
  name=$1
  shift
  got=$(cd "$f" && PATH="$f/bin:$PATH" FIXTURE="$f" CARGO_TARGET_DIR="$f/target" \
    BENCH_SYS="$sys" BENCH_PROC="$f/proc" BENCH_MACHINE=fixture BENCH_WAIT=0 \
    TCTL_INPUT="$sys/class/hwmon/hwmon1/temp1_input" tools/bench.sh "$@" 2>/dev/null)
  jq -nc --arg name "$name" --argjson status "$?" --arg got "$got" --rawfile calls "$f/calls" \
    --slurpfile baseline "$f/tools/bench-baseline.json" \
    '{name: $name, status: $status, report: ($got | fromjson? // {error: $got}),
      calls: ($calls | split("\n") | map(select(length > 0))), baseline: $baseline[0]}'
}

build="cargo bench -p twmodem --bench realtime --no-run"
run="cargo bench -p twmodem --bench realtime -- --noplot"
driven=$(
  {
    cpus "200 236 231 236" "5086181 5086181 5086181 5086181"
    LOAD=0.25 TCTL_AFTER=86000 drive ranked
    cpus "200 236 231 236" "5086181 5086181 5086181 5086181"
    LOAD=0.25 drive rebaselined --rebaseline
    cpus "- - - -" "4000000 4500000 5000000 5000000"
    LOAD=0.25 drive fastest
    cpus "" ""
    LOAD=0.25 BENCH_CORE=3 drive configured
    LOAD=0.25 drive unconfigured
    cpus "236 236" "- -" unsensed
    LOAD=0.25 drive unsensed
    cpus "236 236" "- -"
    LOAD=2.50 drive busy
    LOAD=2.50 BENCH_MAX_LOAD=3 drive busy-allowed
    echo 75000 >"$sys/class/hwmon/hwmon1/temp1_input"
    LOAD=0.25 drive hot
    LOAD=0.25 BENCH_MAX_TCTL=80 drive hot-allowed
  } | jq -sc --arg build "$build" --arg run "$run" '
  def summary: {status, blocked: .report.blocked, problem: .report.problem,
                conditions: .report.conditions, calls};
  def pinned($core): [$build, "taskset -c \($core) \($run)"];
  def conditions($core): {core: $core, governor: "powersave", epp: "balance_performance",
                          temperature: {sensor: "k10temp Tctl", before: 60, after: 60},
                          frequency_mhz: 4300, load: {before: 0.25, after: 1.1}};
  def uncontrolled: .governor = null | .epp = null | .frequency_mhz = null;
  INDEX(.name) as $by
  | [
    {name: "the run is pinned to the lowest-numbered core of the highest prefcore ranking, and records its conditions",
     got: ($by.ranked | summary),
     want: {status: 0, blocked: false, problem: null,
            conditions: (conditions(1) | .temperature.after = 86), calls: pinned(1)}},

    {name: "a rebaseline is pinned and records its conditions with the margins",
     got: ($by.rebaselined | {status, calls, baseline}),
     want: {status: 0, calls: pinned(1),
            baseline: {fixture: {cpu: "Ryzen", conditions: conditions(1),
                                 margins: {afsk1200: 100, g3ruh9600: 100}}}}},

    {name: "with no prefcore ranking, the run is pinned to the lowest-numbered core of the highest cpuinfo_max_freq",
     got: ($by.fastest | summary),
     want: {status: 0, blocked: false, problem: null, conditions: conditions(2), calls: pinned(2)}},

    {name: "with no cpufreq, the run is pinned to BENCH_CORE and records no governor, EPP or frequency",
     got: ($by.configured | summary),
     want: {status: 0, blocked: false, problem: null,
            conditions: (conditions(3) | uncontrolled), calls: pinned(3)}},

    {name: "with no cpufreq and no BENCH_CORE, the run is pinned to core 0",
     got: ($by.unconfigured | summary),
     want: {status: 0, blocked: false, problem: null,
            conditions: (conditions(0) | uncontrolled), calls: pinned(0)}},

    {name: "with no temperature sensor, the run is measured and records no temperature",
     got: ($by.unsensed | summary),
     want: {status: 0, blocked: false, problem: null,
            conditions: (conditions(0) | .temperature = null), calls: pinned(0)}},

    {name: "a busy machine is built for but not measured, and the report says why",
     got: ($by.busy | summary),
     want: {status: 2, blocked: true, problem: "too busy to measure: load 2.5 is above 1",
            conditions: {core: 0, governor: "powersave", epp: "balance_performance",
                         temperature: {sensor: "k10temp Tctl", before: 60},
                         load: {before: 2.5}},
            calls: [$build]}},

    {name: "BENCH_MAX_LOAD raises the load bound",
     got: ($by["busy-allowed"] | {status, calls}),
     want: {status: 0, calls: pinned(0)}},

    {name: "a hot machine is built for but not measured, and the report says why",
     got: ($by.hot | summary),
     want: {status: 2, blocked: true, problem: "too hot to measure: k10temp Tctl 75 C is above 70 C",
            conditions: {core: 0, governor: "powersave", epp: "balance_performance",
                         temperature: {sensor: "k10temp Tctl", before: 75},
                         load: {before: 0.25}},
            calls: [$build]}},

    {name: "BENCH_MAX_TCTL raises the temperature bound",
     got: ($by["hot-allowed"] | {status, calls}),
     want: {status: 0, calls: pinned(0)}}
  ]' 2>&1) || { jq -nc --arg error "$driven" '{blocked: true, error: $error}'; exit 2; }

report=$(jq -nc --argjson pure "$pure" --argjson driven "$driven" '
  ($pure + $driven) as $cases
  | ($cases | map(select(.got != .want) | {name, got, want})) as $failures
  | {cases: ($cases | length), failed: ($failures | length), failures: $failures,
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
