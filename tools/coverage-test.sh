#!/bin/sh
# coverage-test.sh — specification for the coverage check: the comparison
# and the report in coverage.jq, the source inventory of
# coverage-sources.yml, the rules of coverage-inline.yml, and the
# modes of coverage.sh that run no tests.  It runs no cargo build.
# Each case states the exact result.  Emits JSON;
# exit 0 = every case holds, exit 2 = blocked.
cd "$(jj root 2>/dev/null || git rev-parse --show-toplevel)" || exit 1

# The report of `coverage.sh --inline-tests` on a fixture, with its exit
# status.
inline_tests() {
  out=$(tools/coverage.sh --inline-tests "$1" 2>/dev/null)
  status=$?
  printf '%s' "$out" | jq -ec --argjson status "$status" '{blocked, inline, measured, items, status: $status}' \
    2>/dev/null || jq -nc --arg out "$out" '"coverage.sh --inline-tests printed \($out)"'
}
inline=$(inline_tests tools/testdata/coverage/inline.rs)
outline=$(inline_tests tools/testdata/coverage/outline.rs)
measured=$(inline_tests tools/testdata/coverage/measured.rs)
harness=$(inline_tests tools/testdata/coverage/parity/tests.rs)
items=$(inline_tests tools/testdata/coverage/items.rs)

# The source inventory of a fixture tree.
sources=$(ast-grep scan --rule tools/coverage-sources.yml --json=stream \
  tools/testdata/coverage/sources </dev/null 2>/dev/null \
  | jq -sc -L tools 'include "coverage"; sources(.)' 2>/dev/null || echo '"no inventory"')

# The output and exit status of a coverage.sh mode that runs no tests.
run() {
  out=$("$@" 2>/dev/null)
  status=$?
  printf '%s' "$out" | jq -ec --argjson status "$status" '{status: $status, out: .}' \
    2>/dev/null || jq -nc --arg out "$out" --argjson status "$status" '{status: $status, out: $out}'
}
pair='{"schema":2,"lines":[80,100],"files":{"timberwolf/src/a.rs":{"lines":[80,100]}}}'
compare_same=$(printf '{"baseline":%s,"current":%s}' "$pair" "$pair" | run tools/coverage.sh --compare)
compare_drop=$(printf '{"baseline":%s,"current":%s}' "$pair" \
  "$(printf '%s' "$pair" | jq -c '.lines = [79, 100] | .files[].lines = [79, 100]')" \
  | run tools/coverage.sh --compare)
compare_junk=$(printf 'nonsense' | run tools/coverage.sh --compare)
check_filtered=$(run tools/coverage.sh --check -p packetd)
rebaseline_filtered=$(run tools/coverage.sh --rebaseline -p packetd)
crate_dirs=$(cargo metadata --no-deps --offline --format-version 1 2>/dev/null | jq -sc '
  [.[] | (.workspace_root + "/") as $root
   | .packages[].manifest_path | ltrimstr($root) | sub("Cargo\\.toml$"; "")]')
baseline=$(jq -c -L tools --argjson crate_dirs "$crate_dirs" 'include "coverage"; {valid: valid,
  relative: all(.files | keys[]; . as $file | any($crate_dirs[]; . as $dir | $file | startswith($dir)))}' \
  tools/coverage-baseline.json 2>&1 || echo '"unreadable baseline"')

report=$(jq -nc -L tools --argjson inline "$inline" --argjson outline "$outline" \
  --argjson measured "$measured" --argjson harness "$harness" \
  --argjson items "$items" --argjson sources "$sources" \
  --argjson compare_same "$compare_same" --argjson compare_drop "$compare_drop" \
  --argjson compare_junk "$compare_junk" --argjson check_filtered "$check_filtered" \
  --argjson rebaseline_filtered "$rebaseline_filtered" --argjson baseline "$baseline" '
  include "coverage";
  def snap($total; $files): {schema: 2, lines: $total, files: $files};
  def f($l; $fn): {lines: $l, functions: $fn};
  def kinds: {blocked, kinds: ([.violations[].kind] | sort)};
  # A baseline of two files, each with 160 of its 200 lines covered.
  def base: snap([320, 400]; {"timberwolf/src/a.rs": {lines: [160, 200]},
                              "timberwolf/src/b.rs": {lines: [160, 200]}});
  def total: .lines = ([.files[].lines] | [(map(.[0]) | add), (map(.[1]) | add)]);
  def file($name; $lines): .files[$name] = {lines: $lines} | total;
  # An llvm-cov export of the named files, [path, lines covered, count].
  def export($files):
    {type: "llvm.coverage.json.export",
     data: [{files: [$files[] | {filename: ("/w/" + .[0]),
                                 summary: {lines: {covered: .[1], count: .[2]},
                                           functions: {covered: 1, count: 2},
                                           regions: {covered: 3, count: 4}}}]}]};
  def rejected(f): try (f | false) catch true;
  [
    {name: "unchanged",
     got: compare(snap([894, 1000]; {"packetd/src/a.rs": f([900, 1000]; [850, 1000])});
                  snap([894, 1000]; {"packetd/src/a.rs": f([900, 1000]; [850, 1000])})),
     want: {blocked: false, violations: [], lines: {baseline: 89.4, current: 89.4}}},

    {name: "the total drops a tenth",
     got: compare(snap([894, 1000]; {}); snap([893, 1000]; {})),
     want: {blocked: true, violations: [
       {kind: "total", file: null, metric: "lines", baseline: 89.4, current: 89.3}],
       lines: {baseline: 89.4, current: 89.3}}},

    {name: "a file drops half a point",
     got: compare(snap([894, 1000]; {"packetd/src/a.rs": f([900, 1000]; [850, 1000])});
                  snap([894, 1000]; {"packetd/src/a.rs": f([895, 1000]; [845, 1000])})) | kinds,
     want: {blocked: false, kinds: []}},

    {name: "a file drops more than half a point, in lines and in functions",
     got: compare(snap([894, 1000]; {"packetd/src/a.rs": f([900, 1000]; [850, 1000])});
                  snap([894, 1000]; {"packetd/src/a.rs": f([894, 1000]; [840, 1000])})).violations,
     want: [{kind: "file", file: "packetd/src/a.rs", metric: "lines", baseline: 90,
             current: 89.4, tolerance: 0.5},
            {kind: "file", file: "packetd/src/a.rs", metric: "functions", baseline: 85,
             current: 84, tolerance: 0.5}]},

    {name: "a file improves",
     got: compare(snap([894, 1000]; {"packetd/src/a.rs": f([900, 1000]; [850, 1000])});
                  snap([900, 1000]; {"packetd/src/a.rs": f([10, 10]; [3, 3])})) | kinds,
     want: {blocked: false, kinds: []}},

    {name: "a baseline file without functions holds its lines alone",
     got: compare(snap([894, 1000]; {"timberwolf/src/a.rs": {lines: [900, 1000]}});
                  snap([894, 1000]; {"timberwolf/src/a.rs": f([900, 1000]; [0, 1000])})) | kinds,
     want: {blocked: false, kinds: []}},

    {name: "a baseline without a total holds the files alone",
     got: compare(snap(null; {"timberwolf/src/a.rs": {lines: [900, 1000]}});
                  snap([1, 1000]; {"timberwolf/src/a.rs": {lines: [900, 1000]}})),
     want: {blocked: false, violations: [], lines: {baseline: null, current: 0.1}}},

    {name: "new files meet 90 under packetd/protocol, 80 in every other crate, and every line under packetd/protocol/src",
     got: compare(snap([894, 1000]; {});
                  snap([894, 1000]; {"packetd/src/new.rs": f([799, 1000]; [1, 1]),
                                     "packetd/src/ok.rs": f([800, 1000]; [0, 1]),
                                     "packetd/protocol/src/new.rs": f([899, 1000]; [1, 1]),
                                     "packetd/protocol/src/ok.rs": f([900, 1000]; [0, 1]),
                                     "timberwolf/modem/src/new.rs": f([79, 100]; [1, 1]),
                                     "testkit/src/new.rs": f([1, 10]; [1, 1]),
                                     "ubbnode/src/new.rs": f([0, 10]; [0, 1]),
                                     "ubbnode/src/ok.rs": f([80, 100]; [0, 1]),
                                     "ubbnode/src/empty.rs": f([0, 0]; [0, 0])})).violations,
     want: [{kind: "new_file", file: "packetd/protocol/src/new.rs", metric: "lines", limit: 90, current: 89.9},
            {kind: "new_file", file: "packetd/src/new.rs", metric: "lines", limit: 80, current: 79.9},
            {kind: "new_file", file: "testkit/src/new.rs", metric: "lines", limit: 80, current: 10},
            {kind: "new_file", file: "timberwolf/modem/src/new.rs", metric: "lines", limit: 80, current: 79},
            {kind: "new_file", file: "ubbnode/src/new.rs", metric: "lines", limit: 80, current: 0},
            {kind: "incomplete", file: "packetd/protocol/src/new.rs", metric: "lines", limit: 100, current: 89.9},
            {kind: "incomplete", file: "packetd/protocol/src/ok.rs", metric: "lines", limit: 100, current: 90}]},

    {name: "every line of every file under packetd/protocol/src, timberwolf/l2/src and of the shared types of urf is covered",
     got: (snap([22, 27]; {"packetd/protocol/src/a.rs": f([3, 4]; [1, 1]),
                           "packetd/protocol/src/whole.rs": f([5, 5]; [1, 1]),
                           "packetd/protocol/src/empty.rs": f([0, 0]; [0, 0]),
                           "urf/src/station.rs": f([2, 3]; [1, 1]),
                           "timberwolf/l2/src/c.rs": f([0, 1]; [0, 1]),
                           "urf/src/engine/d.rs": f([1, 2]; [1, 1]),
                           "packetd/src/e.rs": f([11, 12]; [1, 1])}) as $now
           | compare($now; $now)),
     want: {blocked: true,
            violations: [{kind: "incomplete", file: "packetd/protocol/src/a.rs", metric: "lines",
                          limit: 100, current: 75},
                         {kind: "incomplete", file: "timberwolf/l2/src/c.rs", metric: "lines",
                          limit: 100, current: 0},
                         {kind: "incomplete", file: "urf/src/station.rs", metric: "lines",
                          limit: 100, current: 66.7}],
            lines: {baseline: 81.5, current: 81.5}}},

    {name: "a removed file",
     got: compare(snap([894, 1000]; {"packetd/src/a.rs": f([900, 1000]; [850, 1000])});
                  snap([894, 1000]; {})) | kinds,
     want: {blocked: false, kinds: []}},

    {name: "unchanged counts", got: compare(base; base) | kinds, want: {blocked: false, kinds: []}},
    {name: "improved counts", got: compare(base; base | file("timberwolf/src/a.rs"; [161, 200])) | kinds,
     want: {blocked: false, kinds: []}},
    {name: "an exact half-point decrease in a file",
     got: compare(base; base | file("timberwolf/src/a.rs"; [159, 200])
                             | file("timberwolf/src/b.rs"; [161, 200])) | kinds,
     want: {blocked: false, kinds: []}},
    {name: "a larger decrease in a file despite an unchanged total",
     got: compare(base; base | file("timberwolf/src/a.rs"; [158, 200])
                             | file("timberwolf/src/b.rs"; [162, 200])) | kinds,
     want: {blocked: true, kinds: ["file"]}},
    {name: "any decrease in the total",
     got: compare(base; base | file("timberwolf/src/a.rs"; [159, 200])) | kinds,
     want: {blocked: true, kinds: ["total"]}},
    {name: "a decrease in the total below the rounding",
     got: ((base | .files |= map_values({lines: [80000, 100000]}) | total) as $fine
           | compare($fine; $fine | file("timberwolf/src/a.rs"; [79999, 100000])) | kinds),
     want: {blocked: true, kinds: ["total"]}},
    {name: "a new file at eighty",
     got: compare(base; base | file("timberwolf/src/new.rs"; [80, 100])) | kinds,
     want: {blocked: false, kinds: []}},
    {name: "a new file below eighty",
     got: compare(base; base | file("timberwolf/src/new.rs"; [79, 100])) | kinds,
     want: {blocked: true, kinds: ["new_file", "total"]}},
    {name: "a new file with no executable lines",
     got: compare(base; base | file("timberwolf/src/new.rs"; [0, 0])) | kinds,
     want: {blocked: false, kinds: []}},
    ([ (base | .schema = 1),
       (base | .files["timberwolf/src/a.rs"].lines = [201, 200]),
       (base | .files["timberwolf/src/a.rs"].lines = [-1, 200]),
       (base | .files["timberwolf/src/a.rs"].lines = [1, 1.5]),
       (base | .files["timberwolf/src/a.rs"].lines = [1, "200"]),
       (base | .files["timberwolf/src/a.rs"].functions = [1]),
       (base | .files["../a.rs"] = {lines: [1, 1]}),
       (base | .files["/a.rs"] = {lines: [1, 1]}),
       (base | .files["timberwolf/gpu/src/lib.rs"] = {lines: [0, 10]}),
       (base | .lines = null),
       (base | .files = [])
     ] | to_entries[] as $invalid
     | {name: "an invalid current snapshot \($invalid.key)",
        got: compare(base; $invalid.value) | kinds,
        want: {blocked: true, kinds: ["invalid"]}}),

    {name: "the snapshot keeps exact counts of lines and functions",
     got: snapshot({totals: {lines: {covered: 894, count: 1000}},
                    files: [{file: "packetd/src/a.rs", lines: {covered: 9, count: 10},
                             functions: {covered: 1, count: 2}}]}),
     want: {schema: 2, lines: [894, 1000],
            files: {"packetd/src/a.rs": {lines: [9, 10], functions: [1, 2]}}}},

    {name: "the report of an llvm-cov export is relative and least covered first",
     got: export([["packetd/src/a.rs", 9, 9], ["packetd/src/b.rs", 0, 1]])
          | report("/w/"; 0; ""; []) | {status, totals, files: [.files[].file], unmeasured, log, blocked},
     want: {status: 0,
            totals: {lines: {covered: 9, count: 10, percent: 90},
                     functions: {covered: 2, count: 4, percent: 50},
                     regions: {covered: 6, count: 8, percent: 75}},
            files: ["packetd/src/b.rs", "packetd/src/a.rs"],
            unmeasured: [], log: null, blocked: false}},

    {name: "a file a binary includes by a path through .. is reported at its own path",
     got: export([["packetd/src/bin/../modems.rs", 9, 10]])
          | report("/w/"; 0; ""; ["packetd/src/modems.rs"]) | {files: [.files[].file], unmeasured},
     want: {files: ["packetd/src/modems.rs"], unmeasured: []}},

    {name: "the GPU crate is left out of the totals and the snapshot, and shown apart",
     got: export([["timberwolf/src/a.rs", 80, 100], ["timberwolf/gpu/src/lib.rs", 0, 200]])
          | report("/w/"; 0; ""; []) | {lines: .totals.lines, gpu: [.excluded[].files[] | {file, lines}],
                                        snapshot: snapshot(.)},
     want: {lines: {covered: 80, count: 100, percent: 80},
            gpu: [{file: "timberwolf/gpu/src/lib.rs", lines: {covered: 0, count: 200, percent: 0}}],
            snapshot: {schema: 2, lines: [80, 100],
                       files: {"timberwolf/src/a.rs": {lines: [80, 100], functions: [1, 2]}}}}},

    {name: "a source the run left unmeasured blocks the check",
     got: export([["timberwolf/src/a.rs", 80, 100]])
          | report("/w/"; 0; ""; ["timberwolf/src/a.rs", "timberwolf/src/b.rs"])
          | check(snap([80, 100]; {"timberwolf/src/a.rs": {lines: [80, 100]}})) | .violations,
     want: [{kind: "unmeasured", file: "timberwolf/src/b.rs"}]},

    {name: "a failed run is blocked with the lines of its log that say why",
     got: {} | report("/w/"; 101; "Compiling x\nerror: oops\ntest result: FAILED. 1 passed\nok"; [])
          | {totals, blocked, log},
     want: {totals: null, blocked: true, log: "error: oops\ntest result: FAILED. 1 passed"}},

    {name: "a run that measured only the GPU crate is blocked",
     got: export([["timberwolf/gpu/src/lib.rs", 0, 200]]) | report("/w/"; 0; ""; []) | .blocked,
     want: true},

    {name: "a report the gate cannot read is an error: duplicate, outside, bad counts",
     got: [rejected(export([["a.rs", 1, 1], ["a.rs", 1, 1]]) | report("/w/"; 0; ""; [])),
           rejected(export([["a.rs", 1, 1]]) | .data[0].files[0].filename = "/x/a.rs"
                    | report("/w/"; 0; ""; [])),
           rejected(export([["a.rs", 101, 100]]) | report("/w/"; 0; ""; []))],
     want: [true, true, true]},

    {name: "check holds a report to a baseline and reports both totals",
     got: {totals: {lines: {covered: 893, count: 1000}},
           files: [{file: "packetd/src/a.rs", lines: {covered: 9, count: 10},
                    functions: {covered: 17, count: 20}}]}
          | check(snap([894, 1000]; {"packetd/src/a.rs": f([900, 1000]; [850, 1000])})),
     want: {blocked: true,
            violations: [{kind: "total", file: null, metric: "lines", baseline: 89.4, current: 89.3}],
            lines: {baseline: 89.4, current: 89.3}}},

    {name: "the baseline file reads back as the snapshot it wrote",
     got: (snap([1, 2]; {"b.rs": {lines: [1, 2]}, "a.rs": f([0, 0]; [1, 1])})
           | [baseline_text] | join("\n") | fromjson),
     want: snap([1, 2]; {"a.rs": f([0, 0]; [1, 1]), "b.rs": {lines: [1, 2]}})},

    {name: "the source inventory is the files with code a test run compiles",
     got: $sources,
     want: ["tools/testdata/coverage/sources/lib.rs",
            "tools/testdata/coverage/sources/net/mod.rs",
            "tools/testdata/coverage/sources/net/wire.rs"]},

    {name: "the baseline is valid and keyed by workspace-relative path",
     got: $baseline, want: {valid: true, relative: true}},

    {name: "--compare holds a snapshot from stdin without running tests",
     got: [($compare_same | {status, blocked: .out.blocked}),
           ($compare_drop | {status, blocked: .out.blocked, kinds: [.out.violations[].kind]}),
           ($compare_junk | {status, blocked: .out.blocked})],
     want: [{status: 0, blocked: false},
            {status: 2, blocked: true, kinds: ["total", "file"]},
            {status: 1, blocked: true}]},

    {name: "the ratchet refuses a narrowed run before running anything",
     got: [$check_filtered, $rebaseline_filtered],
     want: [{status: 2, out: {blocked: true, error: "ratchet requires complete workspace scope"}},
            {status: 2, out: {blocked: true, error: "ratchet requires complete workspace scope"}}]},

    {name: "a test module with an inline body blocks, named by file and line",
     got: $inline,
     want: {blocked: true, status: 2,
            inline: ["tools/testdata/coverage/inline.rs:6",
                     "tools/testdata/coverage/inline.rs:16"],
            measured: [], items: []}},

    {name: "an out-of-line test module and a cfg(not(test)) module are clean",
     got: $outline,
     want: {blocked: false, status: 0, inline: [], measured: [], items: []}},

    {name: "a test module in a file llvm-cov measures blocks, named by file and line",
     got: $measured,
     want: {blocked: true, status: 2, inline: [],
            measured: ["tools/testdata/coverage/measured.rs:6",
                       "tools/testdata/coverage/measured.rs:10"],
            items: []}},

    {name: "a test file declares its own modules and items freely",
     got: $harness,
     want: {blocked: false, status: 0, inline: [], measured: [], items: []}},

    {name: "a test item, enum variant or match arm in a production file blocks, named by file and line",
     got: $items,
     want: {blocked: true, status: 2, inline: [], measured: [],
            items: ["tools/testdata/coverage/items.rs:11",
                    "tools/testdata/coverage/items.rs:18",
                    "tools/testdata/coverage/items.rs:25",
                    "tools/testdata/coverage/items.rs:28",
                    "tools/testdata/coverage/items.rs:39",
                    "tools/testdata/coverage/items.rs:48"]}}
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
