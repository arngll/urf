#!/bin/sh
# tla.sh — the TLA+ check, over every project's models.  Each
# docs/<project>/formal directory has its specifications (.tla), their
# configurations (.cfg), a manifest.json that says what each
# configuration must show, and a results.json of what TLC found.
#
# With no --run it is fast.  With tools/tla.jq it compares each
# results.json with its manifest.json and with the specifications and
# configurations on disk.  It blocks when a configuration is missing
# from the manifest or the disk, when it has no result, when it or its
# specification was edited since its result other than in its comments,
# and when the result is not what the manifest says it should be.  A
# configuration written to show that a property or guard is needed is
# listed as {"spec": S, "expect": "violates", "invariant": NAME} and
# blocks unless TLC finds NAME violated; a temporal property is named
# when the configuration checks only that one.  tools/tla-test.sh
# specifies it.
#
# `--run [CONFIG ...]` is slow: it runs TLC on the named
# configurations, or on every one without a current result, one at a
# time, and records each result as it finishes.  A CONFIG is a path
# (docs/packetd/formal/digipeat.cfg, as in the problems reported) or
# a bare file name found in exactly one formal directory.  Some take
# hours, so run it detached:
#
#   setsid nohup tools/tla.sh --run >/dev/null 2>&1 &
#
# `-p PROJECT` (docs/PROJECT/formal) and `-m MODEL` (a specification's
# name, without .tla) limit either of these; both may be repeated.
#
# `--traces` checks the code against ax25_connected.tla.  It runs the
# paired AX.25 property tests with AX25_TRACE_DIR set, so that the first
# TLA_TRACE_RUNS runs of each (default 10) record a trace of both ends,
# and asks TLC whether ax25_connected_trace.tla admits each trace, using
# tools/tla.jq.  It writes a summary and blocks when a trace is rejected
# or TLC could not decide one; each such trace and TLC's output are kept
# in target/tla-traces/.  It takes long, so run it detached, like --run.
#
# TLC uses TLA_WORKERS threads (default 8) and not every core, because
# the machine is shared with builds and other runs.  TLC keeps its state
# in a scratch directory and not in docs/*/formal/states.  Two runs may
# finish at once, so a results.json is rewritten under a lock,
# results.json.lock beside it (ignored by version control).
# Emits JSON; exit 0 = clean, exit 2 = blocked, exit 1 = the tool failed.
cd "$(dirname "$0")/.." || exit 1

usage() {
  jq -nc --arg e "$1" '{blocked: true, error: "\($e); usage: tools/tla.sh [-p PROJECT] [-m MODEL] [--run [CONFIG ...]]"}'
  exit 2
}

run=false traces=false projects= models=
while [ $# -gt 0 ]; do
  case $1 in
    -p) [ $# -ge 2 ] || usage "-p needs a project"; projects="$projects $2"; shift 2 ;;
    -m) [ $# -ge 2 ] || usage "-m needs a model"; models="$models ${2%.tla}"; shift 2 ;;
    --run) run=true; shift ;;
    --traces) traces=true; shift ;;
    -*) usage "unknown option $1" ;;
    *) $run || usage "a configuration is named only with --run"; break ;;
  esac
done

# The formal directories in scope.
formals=
if [ -n "$projects" ]; then
  for p in $projects; do
    [ -f "docs/$p/formal/manifest.json" ] || usage "no docs/$p/formal/manifest.json"
    formals="$formals docs/$p/formal"
  done
else
  for m in docs/*/formal/manifest.json; do
    [ -e "$m" ] && formals="$formals ${m%/manifest.json}"
  done
fi
specs=$(printf '%s\n' $models | jq -Rsc 'split("\n") | map(select(length > 0))')

scratch=$(mktemp -d) || exit 1
trap 'rm -rf "$scratch"' EXIT

digest() {
  jq -Rsr -L tools 'include "tla"; without_comments' "$1" | sha256sum | cut -d' ' -f1
}

# {config: {tla, cfg}}: the SHA-256 of every configuration in $1 and of
# the specification its manifest names for it, each without its comments.
disk() {
  for path in "$1"/*.tla "$1"/*.cfg; do
    [ -e "$path" ] || continue
    printf '{"%s": "%s"}\n' "${path##*/}" "$(digest "$path")"
  done | jq -cs --slurpfile manifest "$1/manifest.json" '
    (add // {}) as $digests
    | $digests
    | with_entries(select(.key | endswith(".cfg"))
        | .value = {tla: $digests["\($manifest[0][.key].spec).tla"], cfg: .value})'
}

gate() {
  for formal in $formals; do
    [ -f "$formal/results.json" ] || echo '{}' >"$formal/results.json"
    disk "$formal" >"$scratch/disk" || return 1
    jq -nc -L tools --arg dir "$formal" --argjson specs "$specs" \
      --slurpfile manifest "$formal/manifest.json" \
      --slurpfile results "$formal/results.json" --slurpfile disk "$scratch/disk" '
      include "tla";
      {dir: $dir, manifest: $manifest[0], results: $results[0], disk: $disk[0]}
      | narrow($specs)' || return 1
  done | jq -sc -L tools 'include "tla"; check_all(.)'
}

# Record traces from the paired tests and check each against the model.
check_traces() {
  formal=docs/packetd/formal kept=target/tla-traces
  rm -rf "$kept" && mkdir -p "$kept" "$scratch/traces" || return 1
  for test in $(sed -n 's/^    fn \([a-z0-9_]*\)($/\1/p' packetd/protocol/src/ax25/paired/tests.rs); do
    mkdir -p "$scratch/traces/$test"
    AX25_TRACE_DIR="$scratch/traces/$test" AX25_TRACE_LIMIT="${TLA_TRACE_RUNS:-10}" \
      cargo test -q -p protocol --lib "ax25::paired::$test" >"$scratch/cargo" 2>&1 || {
        jq -nc --arg t "$test" --rawfile out "$scratch/cargo" \
          '{test: $t, error: "the test failed", output: ($out | .[-2000:])}'
        return 1
      }
  done
  for trace in "$scratch"/traces/*/*.jsonl; do
    [ -e "$trace" ] || continue
    name=$(basename "$(dirname "$trace")")-$(basename "$trace" .jsonl)
    work=$scratch/check
    rm -rf "$work" && mkdir -p "$work" || return 1
    cp "$formal/ax25_connected.tla" "$formal/ax25_connected_trace.tla" "$work/"
    jq -rs -L tools 'include "tla"; trace_module(.[1:])' "$trace" >"$work/ax25_trace_data.tla" &&
      jq -rs -L tools 'include "tla"; trace_config(.[0]; .[1:])' "$trace" >"$work/trace.cfg" ||
      return 1
    (cd "$work" && "${TLC:-tlc}" -deadlock -workers "${TLA_WORKERS:-8}" -metadir "$work/states" \
       -config trace.cfg ax25_connected_trace) >"$work/out" 2>&1
    status=$?
    verdict=$(jq -Rsr -L tools --argjson s "$status" 'include "tla"; trace_verdict($s)' "$work/out")
    if [ "$verdict" != accepted ]; then
      cp "$trace" "$kept/$name.jsonl" && cp "$work/out" "$kept/$name.tlc"
    fi
    jq -nc --arg t "$name" --arg v "$verdict" --argjson n "$(($(wc -l <"$trace") - 1))" \
      '{trace: $t, steps: $n, verdict: $v}'
  done | jq -sc '{traces: length,
                  accepted: map(select(.verdict == "accepted")) | length,
                  rejected: map(select(.verdict == "rejected") | .trace),
                  errors: map(select(.verdict == "error") | .trace)}
                 | .blocked = (.traces == 0 or (.rejected + .errors | length > 0))'
}

if $traces; then
  report=$(check_traces) || { printf '%s\n' "$report"; exit 1; }
  printf '%s\n' "$report"
  printf '%s' "$report" | jq -e '.blocked | not' >/dev/null || exit 2
  exit 0
fi

if ! $run; then
  report=$(gate) || exit 1
  printf '%s\n' "$report"
  printf '%s' "$report" | jq -e '.blocked | not' >/dev/null || exit 2
  exit 0
fi

# The configurations to run, as paths.
if [ $# -eq 0 ]; then
  report=$(gate) || exit 1
  for formal in $formals; do
    [ -f "$formal/results.json" ] || continue
    jq -c --arg f "$formal" 'with_entries(.key = "\($f)/\(.key)" | .value = .value.seconds)' \
      "$formal/results.json"
  done | jq -sc 'add // {}' >"$scratch/seconds" || exit 1
  set -- $(printf '%s' "$report" |
    jq -r -L tools --slurpfile seconds "$scratch/seconds" 'include "tla";
      [.problems[] | select(.problem == "no result" or .problem == "stale") | .config]
      | quickest_first($seconds[0])[]')
else
  for config; do
    case $config in
      */*) path=$config ;;
      *) path=
         for formal in $formals; do
           [ -f "$formal/$config" ] || continue
           [ -z "$path" ] || { path=ambiguous; break; }
           path=$formal/$config
         done ;;
    esac
    printf '%s\n' "${path:-$config}"
  done >"$scratch/paths"
  set -- $(cat "$scratch/paths")
fi

export TLC_JAVA_OPTS="$TLC_JAVA_OPTS -XX:+UseParallelGC"
status=0
for path; do
  formal=${path%/*} config=${path##*/}
  manifest=$formal/manifest.json results=$formal/results.json
  spec=
  [ -f "$path" ] && [ -f "$manifest" ] &&
    spec=$(jq -r --arg c "$config" '.[$c].spec // empty' "$manifest")
  if [ "$path" = ambiguous ] || [ ! -f "$path" ]; then
    jq -nc --arg c "$path" '{config: $c, error: "no such configuration, or more than one"}'
    status=2; continue
  elif [ -z "$spec" ]; then
    jq -nc --arg c "$path" '{config: $c, error: "not in the manifest"}'
    status=2; continue
  fi
  [ -f "$results" ] || echo '{}' >"$results"
  tla=$(digest "$formal/$spec.tla")
  cfg=$(digest "$path")
  properties=$(jq -Rsc -L tools 'include "tla"; properties' "$path")
  rm -rf "$scratch/states"
  start=$(date +%s)
  (cd "$formal" && "${TLC:-tlc}" -deadlock -workers "${TLA_WORKERS:-8}" \
     -metadir "$scratch/states" -config "$config" "$spec") >"$scratch/out" 2>&1
  tlc_status=$?
  seconds=$(($(date +%s) - start))
  jq -Rsc -L tools --arg tla "$tla" --arg cfg "$cfg" --argjson status "$tlc_status" \
    --argjson properties "$properties" --argjson seconds "$seconds" '
    include "tla"; {tla: $tla, cfg: $cfg} + parse($status; $properties) + {seconds: $seconds}' \
    "$scratch/out" >"$scratch/result" || exit 1
  flock "$results.lock" sh -c '
    jq -r --arg c "$1" --slurpfile r "$2" "
      .[\$c] = \$r[0] | to_entries | sort_by(.key)
      | \"{\", (map(\"  \\(.key | tojson): \\(.value | tojson)\") | join(\",\\n\")), \"}\"
    " "$3" >"$3.new" && mv -f "$3.new" "$3"' sh "$config" "$scratch/result" "$results" ||
    exit 1
  jq -c --arg c "$path" '{config: $c} + .' "$scratch/result"
done
exit $status
