#!/bin/sh
cd "$(dirname "$0")/.." || exit 1

formal=docs/formal
manifest=$formal/manifest.json
results=$formal/results.json
[ -f "$results" ] || echo '{}' >"$results"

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
  flock "$results.lock" sh -c '
    jq -r --arg c "$1" --slurpfile r "$2" "
      .[\$c] = \$r[0] | to_entries | sort_by(.key)
      | \"{\", (map(\"  \\(.key | tojson): \\(.value | tojson)\") | join(\",\\n\")), \"}\"
    " "$3" >"$3.new" && mv -f "$3.new" "$3"' sh "$config" "$scratch/result" "$results"
  jq -c --arg c "$config" '{config: $c} + .' "$scratch/result"
done
rm -f "$results.lock"
