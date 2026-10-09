#!/bin/sh
# mutants-test.sh — specification for the names mutants.jq gives
# mutants, which tools/mutants-baseline.json and
# tools/mutants-allowed.json are keyed on.  Each case states the exact
# name.  Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

stub=$(mktemp -d) || exit 1
trap 'rm -rf "$stub"' EXIT
cat >"$stub/cargo" <<'CARGO'
#!/bin/sh
while [ "$1" != --output ]; do shift; done
mkdir -p "$2/mutants.out"
jq -rn 'range(4000) | "packetd/protocol/src/a.rs:\(.):44: replace + with - in F::to_vec"' \
  >"$2/mutants.out/caught.txt"
jq -n '[range(4000) | {name: "packetd/protocol/src/a.rs:\(.):44: replace + with - in F::to_vec",
                       diff: "---\n+++\n@@\n+        let n = \(.);"}]' \
  >"$2/mutants.out/mutants.json"
CARGO
chmod +x "$stub/cargo"
PATH=$stub:$PATH tools/mutants.sh -p stub --run >"$stub/run" 2>&1
printf '%s' "$(cat "$stub/run")" | jq -s . >"$stub/runs" 2>/dev/null || echo '[]' >"$stub/runs"

report=$(jq -nc -L tools --slurpfile run "$stub/runs" '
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
     got: $run[0][0].crates.stub | {caught, missed, status},
     want: {caught: 4000, missed: 0, status: 0}}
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
