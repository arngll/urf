#!/bin/sh
# tla.sh — the TLA+ gate, over every project's models: each
# docs/<project>/formal directory holds its specifications (.tla), their
# configurations (.cfg), a manifest.json that says what each
# configuration must show, and a results.json of what TLC found.
#
# With no --run it is fast: it reads each results.json against its
# manifest.json and the specifications and configurations on disk,
# through tools/tla.jq, and blocks when a configuration is missing from
# the manifest or the disk, has no result, has a result for a
# specification or configuration since edited, or found other than
# what the manifest says it should.  A configuration written to show
# that a property or guard is needed is listed as
# {"spec": S, "expect": "violates", "invariant": NAME} and blocks
# unless TLC finds NAME violated; a temporal property is named when the
# configuration checks only that one.  tools/tla-test.sh specifies it.
#
# `--run [CONFIG ...]` is the slow half: it runs TLC on the named
# configurations, or on every one without a current result, one at a
# time, and records each result as it finishes.  A CONFIG is a path
# (docs/packetd/formal/digipeat.cfg, as the gate's problems name it) or
# a bare file name found in exactly one formal directory.  Some take
# hours, so run it detached:
#
#   setsid nohup tools/tla.sh --run >/dev/null 2>&1 &
#
# `-p PROJECT` (docs/PROJECT/formal) and `-m MODEL` (a specification's
# name, without .tla) narrow either half; both repeat.
#
# TLC uses TLA_WORKERS threads (default 8), not every core: the
# machine is shared with builds and other runs.  TLC keeps its state in
# a scratch directory, never docs/*/formal/states.  Two runs may finish
# at once, so a results.json is rewritten under a lock,
# results.json.lock beside it (ignored by version control).
# Emits JSON; exit 0 = clean, exit 2 = blocked, exit 1 = the tool failed.
cd "$(dirname "$0")/.." || exit 1

usage() {
  jq -nc --arg e "$1" '{blocked: true, error: "\($e); usage: tools/tla.sh [-p PROJECT] [-m MODEL] [--run [CONFIG ...]]"}'
  exit 2
}

run=false projects= models=
while [ $# -gt 0 ]; do
  case $1 in
    -p) [ $# -ge 2 ] || usage "-p needs a project"; projects="$projects $2"; shift 2 ;;
    -m) [ $# -ge 2 ] || usage "-m needs a model"; models="$models ${2%.tla}"; shift 2 ;;
    --run) run=true; shift ;;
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

# {config: {tla, cfg}}: the SHA-256 of every configuration in $1 and of
# the specification its manifest names for it.
disk() {
  for path in "$1"/*.cfg; do
    [ -e "$path" ] || continue
    config=${path##*/}
    spec=$(jq -r --arg c "$config" '.[$c].spec // empty' "$1/manifest.json")
    tla=null
    [ -n "$spec" ] && [ -f "$1/$spec.tla" ] &&
      tla=\"$(sha256sum <"$1/$spec.tla" | cut -d' ' -f1)\"
    printf '{"%s": {"tla": %s, "cfg": "%s"}}\n' \
      "$config" "$tla" "$(sha256sum <"$path" | cut -d' ' -f1)"
  done | jq -cs 'add // {}'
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

if ! $run; then
  report=$(gate) || exit 1
  printf '%s\n' "$report"
  printf '%s' "$report" | jq -e '.blocked | not' >/dev/null || exit 2
  exit 0
fi

# The configurations to run, as paths.
if [ $# -eq 0 ]; then
  report=$(gate) || exit 1
  set -- $(printf '%s' "$report" |
    jq -r '.problems[] | select(.problem == "no result" or .problem == "stale") | .config')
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
  tla=$(sha256sum <"$formal/$spec.tla" | cut -d' ' -f1)
  cfg=$(sha256sum <"$path" | cut -d' ' -f1)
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
