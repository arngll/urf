#!/bin/sh
# mutants-test.sh — specification for the names mutants.jq gives
# mutants, which tools/mutants-baseline.json and
# tools/mutants-allowed.json are keyed on.  Each case states the exact
# name.  Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

stub=$(mktemp -d) || exit 1
cp tools/mutants-baseline.json "$stub/baseline"
trap 'cp "$stub/baseline" tools/mutants-baseline.json; rm -rf "$stub"' EXIT
cat >"$stub/cargo" <<'CARGO'
#!/bin/sh
while [ "$1" != -p ]; do shift; done
crate=$2
while [ "$1" != --output ]; do shift; done
mkdir -p "$2/mutants.out"
case $crate in
  empty) echo '[]' >"$2/mutants.out/mutants.json"; exit 0 ;;
  failed) echo '[]' >"$2/mutants.out/mutants.json"; exit 4 ;;
esac
jq -rn 'range(4000) | "packetd/protocol/src/a.rs:\(.):44: replace + with - in F::to_vec"' \
  >"$2/mutants.out/caught.txt"
jq -n '[range(4000) | {name: "packetd/protocol/src/a.rs:\(.):44: replace + with - in F::to_vec",
                       diff: "---\n+++\n@@\n+        let n = \(.);"}]' \
  >"$2/mutants.out/mutants.json"
CARGO
chmod +x "$stub/cargo"
run() {
  file=$1
  shift
  PATH=$stub:$PATH tools/mutants.sh "$@" >"$stub/out" 2>&1
  status=$?
  printf '%s' "$(cat "$stub/out")" | jq -s -c --argjson status "$status" '{status: $status, json: .}' \
    >"$file" 2>/dev/null || jq -nc --argjson status "$status" '{status: $status, json: []}' >"$file"
}
run "$stub/runs" -p stub --run
run "$stub/empty-run" -p empty --run
run "$stub/empty-rebaseline" -p empty --rebaseline
run "$stub/failed-rebaseline" -p failed --rebaseline
jq -c 'has("empty") or has("failed")' tools/mutants-baseline.json >"$stub/recorded"

report=$(jq -nc -L tools --slurpfile run "$stub/runs" --slurpfile empty_run "$stub/empty-run" \
  --slurpfile empty_rebaseline "$stub/empty-rebaseline" \
  --slurpfile failed_rebaseline "$stub/failed-rebaseline" --slurpfile recorded "$stub/recorded" '
  include "mutants";
  def mutant($at; $line; $mutated):
    {name: "packetd/protocol/src/a.rs:\($at):44: replace + with - in F::to_vec",
     diff: (["--- packetd/protocol/src/a.rs",
             "+++ replace + with - in F::to_vec",
             "@@ -\($at),3 +\($at),3 @@",
             "     pub fn to_vec(&self) -> Vec<u8> {",
             "-        \($line)",
             "+        \($mutated)",
             "         out"] | join("\n"))};
  def header_max($at):
    mutant($at; "let header_max = 2 + 8;";
           "let header_max = 2 - /* ~ changed by cargo-mutants ~ */ 8;");
  def length_bound($at):
    mutant($at; "let n = out.len() + 1;";
           "let n = out.len() - /* ~ changed by cargo-mutants ~ */ 1;");
  [
    {name: "a mutant is named less its line and column, and by the line it mutates",
     got: header_max(558) | key,
     want: "packetd/protocol/src/a.rs: replace + with - in F::to_vec: let header_max = 2 - /* ~ changed by cargo-mutants ~ */ 8;"},

    {name: "two mutants of one name in one function have two names",
     got: [header_max(558), length_bound(571)] | map(key),
     want: ["packetd/protocol/src/a.rs: replace + with - in F::to_vec: let header_max = 2 - /* ~ changed by cargo-mutants ~ */ 8;",
            "packetd/protocol/src/a.rs: replace + with - in F::to_vec: let n = out.len() - /* ~ changed by cargo-mutants ~ */ 1;"]},

    {name: "a mutant an edit elsewhere moves keeps its name",
     got: header_max(600) | key,
     want: header_max(558) | key},

    {name: "cargo-mutants names are named by the mutants they name",
     got: ["packetd/protocol/src/a.rs:571:44: replace + with - in F::to_vec"]
          | named([header_max(558), length_bound(571)]),
     want: ["packetd/protocol/src/a.rs: replace + with - in F::to_vec: let n = out.len() - /* ~ changed by cargo-mutants ~ */ 1;"]},

    {name: "a crate whose names outrun an argument list is counted",
     got: $run[0].json[0].crates.stub | {caught, missed, status, refused},
     want: {caught: 4000, missed: 0, status: 0, refused: null}},

    {name: "a run that tests no mutant blocks",
     got: {status: $empty_run[0].status, blocked: $empty_run[0].json[0].blocked,
           crate: ($empty_run[0].json[0].crates.empty | {caught, missed, timeout, refused})},
     want: {status: 2, blocked: true,
            crate: {caught: 0, missed: 0, timeout: 0, refused: "cargo mutants tested no mutant"}}},

    {name: "a rebaseline that tests no mutant blocks",
     got: $empty_rebaseline[0] | {status, json},
     want: {status: 2, json: [{rebaselined: false, blocked: true,
                               refused: {empty: "cargo mutants tested no mutant"}}]}},

    {name: "a rebaseline cargo mutants fails blocks",
     got: $failed_rebaseline[0] | {status, json},
     want: {status: 2, json: [{rebaselined: false, blocked: true,
                               refused: {failed: "cargo mutants exited 4"}}]}},

    {name: "a refused rebaseline records nothing",
     got: $recorded[0],
     want: false}
  ]
  | map(select(.got != .want) | {name, got, want}) as $failures
  | {cases: length, failed: ($failures | length), failures: $failures,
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
