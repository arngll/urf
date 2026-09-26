#!/bin/sh
# tla.sh — the TLA+ gate.  With no arguments it is fast: it reads
# docs/formal/results.json against docs/formal/manifest.json and the
# specifications and configurations on disk, through tools/tla.jq, and
# blocks when a configuration is missing from the manifest or the
# disk, has no result, has a result for a specification or
# configuration since edited, or found other than what the manifest
# says it should.  tools/tla-test.sh specifies it.
#
# `--run [config.cfg ...]` is the slow half: it runs TLC on the named
# configurations, or on every one without a current result, one at a
# time, and records each result as it finishes.  Some take hours, so
# run it detached:
#
#   setsid nohup tools/tla.sh --run >/dev/null 2>&1 &
#
# TLC uses TLA_WORKERS threads (default 8), not every core: the
# machine is shared with builds and other runs.
# TLC keeps its state in a scratch directory, never docs/formal/states.
# Emits JSON; exit 0 = clean, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

formal=docs/formal
manifest=$formal/manifest.json
results=$formal/results.json
[ -f "$results" ] || echo '{}' >"$results"

# {config: {tla, cfg}}: the SHA-256 of every configuration on disk and
# of the specification the manifest names for it.
disk() {
  for cfg_file in "$formal"/*.cfg; do
    [ -e "$cfg_file" ] || continue
    config=${cfg_file##*/}
    spec=$(jq -r --arg c "$config" '.[$c].spec // empty' "$manifest")
    tla=null
    [ -n "$spec" ] && tla=\"$(sha256sum <"$formal/$spec.tla" | cut -d' ' -f1)\"
    printf '{"%s": {"tla": %s, "cfg": "%s"}}\n' \
      "$config" "$tla" "$(sha256sum <"$cfg_file" | cut -d' ' -f1)"
  done | jq -cs 'add // {}'
}

gate() {
  jq -nc -L tools --slurpfile manifest "$manifest" --slurpfile results "$results" \
    --argjson disk "$(disk)" '
    include "tla"; check($manifest[0]; $results[0]; $disk)'
}

if [ "$1" != --run ]; then
  gate | jq -c '., if .blocked then "" | halt_error(2) else empty end'
  exit
fi
shift

if [ $# -eq 0 ]; then
  set -- $(gate | jq -r '.problems[] | select(.problem == "no result" or .problem == "stale") | .config')
fi

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export TLC_JAVA_OPTS="$TLC_JAVA_OPTS -XX:+UseParallelGC"

for config; do
  spec=$(jq -r --arg c "$config" '.[$c].spec // empty' "$manifest")
  if [ -z "$spec" ]; then
    jq -nc --arg c "$config" '{config: $c, error: "not in the manifest"}'
    continue
  fi
  tla=$(sha256sum <"$formal/$spec.tla" | cut -d' ' -f1)
  cfg=$(sha256sum <"$formal/$config" | cut -d' ' -f1)
  properties=$(jq -Rsc -L tools 'include "tla"; properties' "$formal/$config")
  rm -rf "$scratch/states"
  start=$(date +%s)
  (cd "$formal" && tlc -deadlock -workers "${TLA_WORKERS:-8}" -metadir "$scratch/states" \
     -config "$config" "$spec") >"$scratch/out" 2>&1
  status=$?
  seconds=$(($(date +%s) - start))
  jq -Rsc -L tools --arg tla "$tla" --arg cfg "$cfg" --argjson status "$status" \
    --argjson properties "$properties" --argjson seconds "$seconds" '
    include "tla"; {tla: $tla, cfg: $cfg} + parse($status; $properties) + {seconds: $seconds}' \
    "$scratch/out" >"$scratch/result"
  # Two runs may finish at once; the record is rewritten under a lock.
  flock "$results.lock" sh -c '
    jq -r --arg c "$1" --slurpfile r "$2" "
      .[\$c] = \$r[0] | to_entries | sort_by(.key)
      | \"{\", (map(\"  \\(.key | tojson): \\(.value | tojson)\") | join(\",\\n\")), \"}\"
    " "$3" >"$3.new" && mv -f "$3.new" "$3"' sh "$config" "$scratch/result" "$results"
  jq -c --arg c "$config" '{config: $c} + .' "$scratch/result"
done
rm -f "$results.lock"
