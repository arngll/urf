#!/bin/sh
# fuzz-test.sh — specification for the fuzz check.
#
# The first part uses `tools/fuzz.sh --compare`, and tests how a
# libFuzzer run's exit status and log are turned into a result, and how
# the check decides from the results, the budgets and the targets of
# each fuzz crate.  The logs in tools/testdata/fuzz/ are the last 200
# lines of real cargo-fuzz runs of a scratch crate, with the flags that
# fuzz.sh passes: a clean run of 1000, a run stopped by its 2-second
# limit, a panic, a hang, a 600 MB allocation and a build error.
#
# The second part runs fuzz.sh itself in a fixture workspace, with a stub
# `cargo` first on PATH that records each call and prints what libFuzzer
# would.  It tests which crates fuzz.sh finds, where it runs each target
# from, the flags and corpus it passes, and what it reports for a crate
# whose targets cannot be listed.
#
# Each case states the exact report.  Emits JSON; exit 0 = every case
# holds, exit 2 = blocked, 1 = this script failed.
cd "$(dirname "$0")/.." || exit 1

logs=tools/testdata/fuzz
cases=$(jq -nc --rawfile clean "$logs/clean.log" --rawfile short "$logs/short.log" \
  --rawfile crash "$logs/crash.log" --rawfile hang "$logs/hang.log" \
  --rawfile oom "$logs/oom.log" --rawfile broken "$logs/broken.log" '
  def budget: {runs: 1000, seconds: 60, max_len: 64};
  def gate($runs): {budgets: {c: {t: budget}}, listed: {c: ["t"]}, runs: $runs, override: null};
  def run($status; $log): {crate: "c", target: "t", status: $status, log: $log};
  def result: {crate: "c", target: "t", runs: 1000, done: 0, seconds: 0};
  def artifacts: "/home/cross/tmp/claude-139393/props-fuzz-fixture/fuzz/artifacts";
  [
    {name: "a clean run of its budgeted executions passes",
     input: gate([run(0; $clean)]),
     want: {targets: [result + {done: 1000, clean: true, failure: null, evidence: []}],
            unbudgeted: [], missing: [], unlisted: {}, blocked: false}},

    {name: "a run its time budget stops short of its executions blocks",
     input: (gate([run(0; $short)]) | .budgets.c.t.runs = 1000000000),
     want: {targets: [result + {runs: 1000000000, done: 502502, seconds: 3,
                                clean: false, failure: "short", evidence: []}],
            unbudgeted: [], missing: [], unlisted: {}, blocked: true}},

    {name: "FUZZ_RUNS replaces every budget'"'"'s executions",
     input: (gate([run(0; $short)]) | .budgets.c.t.runs = 1000000000 | .override = 1000),
     want: {targets: [result + {done: 502502, seconds: 3, clean: true,
                                failure: null, evidence: []}],
            unbudgeted: [], missing: [], unlisted: {}, blocked: false}},

    {name: "a panic is a crash, with its input",
     input: gate([run(1; $crash)]),
     want: {targets: [result + {clean: false, failure: "crash", evidence: [
       "thread '"'"'<unnamed>'"'"' (2416913) panicked at fuzz_targets/crash.rs:2:75:",
       "==2416913== ERROR: libFuzzer: deadly signal",
       "SUMMARY: libFuzzer: deadly signal",
       "artifact_prefix='"'"'\(artifacts)/crash/'"'"'; Test unit written to \(artifacts)/crash/crash-5d1be7e9dda1ee8896be5b7e34a85ee16452a7b4"]}],
            unbudgeted: [], missing: [], unlisted: {}, blocked: true}},

    {name: "an input over ten seconds is a hang",
     input: gate([run(1; $hang)]),
     want: {targets: [result + {clean: false, failure: "hang", evidence: [
       "artifact_prefix='"'"'\(artifacts)/hang/'"'"'; Test unit written to \(artifacts)/hang/timeout-5d1be7e9dda1ee8896be5b7e34a85ee16452a7b4",
       "==2417130== ERROR: libFuzzer: timeout after 11 seconds",
       "SUMMARY: libFuzzer: timeout"]}],
            unbudgeted: [], missing: [], unlisted: {}, blocked: true}},

    {name: "an allocation over the malloc limit is out of memory",
     input: gate([run(1; $oom)]),
     want: {targets: [result + {clean: false, failure: "out of memory", evidence: [
       "==2418162== ERROR: libFuzzer: out-of-memory (malloc(629145600))",
       "artifact_prefix='"'"'\(artifacts)/oom/'"'"'; Test unit written to \(artifacts)/oom/oom-5d1be7e9dda1ee8896be5b7e34a85ee16452a7b4",
       "SUMMARY: libFuzzer: out-of-memory"]}],
            unbudgeted: [], missing: [], unlisted: {}, blocked: true}},

    {name: "a target that does not build is an error",
     input: gate([run(1; $broken)]),
     want: {targets: [result + {clean: false, failure: "error", evidence: [
       "error[E0308]: mismatched types",
       "error: could not compile `fixture-fuzz` (bin \"broken\") due to 1 previous error"]}],
            unbudgeted: [], missing: [], unlisted: {}, blocked: true}},

    {name: "a target with no budget and a budget with no target block, crate by crate",
     input: {budgets: {c: {t: budget, gone: budget}, d: {t: budget}, e: {t: budget}},
             listed: {c: ["t", "new"], d: ["t"]},
             runs: [run(0; $clean), run(0; $clean) + {crate: "d"}], override: null},
     want: {targets: [result + {done: 1000, clean: true, failure: null, evidence: []},
                      result + {crate: "d", done: 1000, clean: true, failure: null, evidence: []}],
            unbudgeted: ["c/new"], missing: ["c/gone", "e/t"], unlisted: {}, blocked: true}},

    {name: "a crate whose targets cannot be listed blocks, its budgets not missing",
     input: {budgets: {c: {t: budget}, d: {t: budget}}, listed: {c: ["t"]},
             unlisted: {d: "error: no such command: `fuzz`\n"},
             runs: [run(0; $clean)], override: null},
     want: {targets: [result + {done: 1000, clean: true, failure: null, evidence: []}],
            unbudgeted: [], missing: [],
            unlisted: {d: "error: no such command: `fuzz`\n"}, blocked: true}},

    {name: "no targets block",
     input: {budgets: {}, listed: {}, runs: [], override: null},
     want: {targets: [], unbudgeted: [], missing: [], unlisted: {}, blocked: true}}
  ]')

fixture=$(mktemp -d) || exit 1
trap 'rm -rf "$fixture"' EXIT HUP INT TERM

# The fixture has crates a and b/c with fuzz crates, a fuzz/ that does
# not use cargo-fuzz, one under target/, one that version control ignores
# and one whose `fuzz list` fails.
f=$fixture
mkdir -p "$f/tools" "$f/bin" "$f/a/fuzz/corpus/one" "$f/b/c/fuzz" "$f/plain/fuzz" \
  "$f/target/stale/fuzz" "$f/broken/fuzz" "$f/ignored/fuzz" || exit 1
cp tools/fuzz.sh tools/fuzz.jq "$f/tools/" || exit 1
printf '/target/\n/ignored/\n' >"$f/.gitignore"
for crate in a b/c target/stale broken ignored; do
  printf '[package]\nname = "fuzz"\n\n[package.metadata]\ncargo-fuzz = true\n' \
    >"$f/$crate/fuzz/Cargo.toml"
done
printf '[package]\nname = "fuzz"\n' >"$f/plain/fuzz/Cargo.toml"
printf 'one\ntwo\n' >"$f/a/fuzz/targets"
printf 'three\n' >"$f/b/c/fuzz/targets"
printf 'seed' >"$f/a/fuzz/corpus/one/s1"
printf 'seed' >"$f/a/fuzz/corpus/one/s2"
cat >"$f/tools/fuzz.json" <<'EOF'
{
  "a": {"one": {"runs": 10, "seconds": 5, "max_len": 64},
        "two": {"runs": 20, "seconds": 6, "max_len": 128}},
  "b/c": {"three": {"runs": 30, "seconds": 7, "max_len": 256}},
  "broken": {"four": {"runs": 40, "seconds": 8, "max_len": 512}}
}
EOF
# In the stub, `cargo +nightly fuzz list` prints fuzz/targets, or fails
# where there is none.  `cargo +nightly fuzz run T CORPUS -- FLAGS`
# records its directory, T, the corpus's files and FLAGS, and reports
# that it finished the number of runs given by -runs.
cat >"$f/bin/cargo" <<'EOF'
#!/bin/sh
[ "$1 $2" = "+nightly fuzz" ] || { echo "stub cargo: $*" >&2; exit 101; }
case $3 in
  list) [ -f fuzz/targets ] || { echo "error: no targets" >&2; exit 1; }
        cat fuzz/targets ;;
  run) target=$4 corpus=$5
       shift 6
       here=${PWD#"$FIXTURE"/}
       seeds=$(ls "$corpus" | tr '\n' ' ')
       echo "$here $target [$seeds] $*" >>"$FIXTURE/calls"
       runs=$(printf '%s\n' "$@" | sed -n 's/^-runs=//p')
       echo "Done $runs runs in 0 second(s)" ;;
esac
EOF
chmod +x "$f/bin/cargo"
git -C "$f" init -q || exit 1

# drive NAME [ARG]...: run fuzz.sh in the fixture, and print its report,
# its exit status and the calls that the stub recorded.
drive() {
  : >"$f/calls"
  name=$1
  shift
  got=$(cd "$f" && PATH="$f/bin:$PATH" FIXTURE="$f" tools/fuzz.sh "$@" 2>/dev/null)
  jq -nc --arg name "$name" --argjson status "$?" --arg got "$got" --rawfile calls "$f/calls" \
    '{name: $name, status: $status, report: ($got | fromjson? // {error: $got}),
      calls: ($calls | split("\n") | map(select(length > 0)))}'
}
flags() { printf -- '-runs=%s -seed=1 -max_len=%s -max_total_time=%s -timeout=10 -rss_limit_mb=2048 -malloc_limit_mb=512' "$@"; }
driven=$(
  {
    drive every
    FUZZ_RUNS=3 drive narrowed -p a
    drive unknown -p nowhere
  } | jq -sc --arg one "$(flags 10 64 5)" --arg two "$(flags 20 128 6)" \
    --arg three "$(flags 30 256 7)" --arg short "$(flags 3 64 5)" --arg short2 "$(flags 3 128 6)" '
  def summary: {status, blocked: .report.blocked,
                targets: [.report.targets[]? | "\(.crate)/\(.target) \(.done)/\(.runs) \(.clean)"],
                unlisted: (.report.unlisted // {} | keys), missing: .report.missing,
                unbudgeted: .report.unbudgeted, error: .report.error, calls};
  INDEX(.name) as $by
  | [
    {name: "every cargo-fuzz crate runs from its own directory, seeded from its corpus, within its budgets",
     got: ($by.every | summary),
     want: {status: 2, blocked: true,
            targets: ["a/one 10/10 true", "a/two 20/20 true", "b/c/three 30/30 true"],
            unlisted: ["broken"], missing: [], unbudgeted: [], error: null,
            calls: ["a one [s1 s2 ] \($one)", "a two [] \($two)", "b/c three [] \($three)"]}},
    {name: "-p narrows to a crate, and FUZZ_RUNS replaces its executions",
     got: ($by.narrowed | summary),
     want: {status: 0, blocked: false,
            targets: ["a/one 3/3 true", "a/two 3/3 true"],
            unlisted: [], missing: [], unbudgeted: [], error: null,
            calls: ["a one [s1 s2 ] \($short)", "a two [] \($short2)"]}},
    {name: "-p naming no fuzz crate blocks and runs nothing",
     got: ($by.unknown | summary),
     want: {status: 2, blocked: true, targets: [], unlisted: [], missing: null,
            unbudgeted: null, error: "no fuzz crate nowhere", calls: []}}
  ]')

{
  count=$(printf '%s' "$cases" | jq length)
  i=0
  while [ "$i" -lt "$count" ]; do
    case=$(printf '%s' "$cases" | jq -c ".[$i]")
    got=$(printf '%s' "$case" | jq -c .input | tools/fuzz.sh --compare 2>/dev/null)
    jq -nc --argjson case "$case" --arg got "$got" \
      '{name: $case.name, got: ($got | fromjson? // $got), want: $case.want}'
    i=$((i + 1))
  done
  printf '%s' "$driven" | jq -c '.[]'
} | jq -sc '
  map(select(.got != .want)) as $failures
  | {cases: length, failed: ($failures | length), failures: $failures,
     blocked: ($failures | length > 0)}
  | ., if .blocked then "" | halt_error(2) else empty end'
