#!/bin/sh
# coverage-test.sh — specification for the coverage ratchet in
# coverage.jq, and for the check that a test module has a file of its
# own.  Each case states the exact result.  Emits JSON;
# exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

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

report=$(jq -nc -L tools --argjson inline "$inline" --argjson outline "$outline" \
  --argjson measured "$measured" --argjson harness "$harness" \
  --argjson items "$items" '
  include "coverage";
  def snap($total; $files): {lines: $total, files: $files};
  [
    {name: "unchanged",
     got: compare(snap(894; {"src/a.rs": [900, 850]});
                  snap(894; {"src/a.rs": [900, 850]})),
     want: {blocked: false, violations: []}},

    {name: "the total drops a tenth",
     got: compare(snap(894; {}); snap(893; {})),
     want: {blocked: true, violations: [
       {file: null, metric: "lines", limit: 89.4, current: 89.3}]}},

    {name: "a file drops half a point",
     got: compare(snap(894; {"src/a.rs": [900, 850]});
                  snap(894; {"src/a.rs": [895, 845]})),
     want: {blocked: false, violations: []}},

    {name: "a file drops more than half a point",
     got: compare(snap(894; {"src/a.rs": [900, 850]});
                  snap(894; {"src/a.rs": [894, 840]})),
     want: {blocked: true, violations: [
       {file: "src/a.rs", metric: "lines", limit: 89.5, current: 89.4},
       {file: "src/a.rs", metric: "functions", limit: 84.5, current: 84}]}},

    {name: "a file improves",
     got: compare(snap(894; {"src/a.rs": [900, 850]});
                  snap(900; {"src/a.rs": [1000, 1000]})),
     want: {blocked: false, violations: []}},

    {name: "new files meet 80 under src and 90 under protocol/src",
     got: compare(snap(894; {});
                  snap(894; {"src/new.rs": [799, 1000],
                             "src/ok.rs": [800, 0],
                             "protocol/src/new.rs": [899, 1000],
                             "protocol/src/ok.rs": [900, 0],
                             "testkit/src/new.rs": [100, 100]})),
     want: {blocked: true, violations: [
       {file: "protocol/src/new.rs", metric: "lines", limit: 90, current: 89.9},
       {file: "src/new.rs", metric: "lines", limit: 80, current: 79.9}]}},

    {name: "a removed file",
     got: compare(snap(894; {"src/a.rs": [900, 850]}); snap(894; {})),
     want: {blocked: false, violations: []}},

    {name: "the snapshot keeps lines and functions in tenths",
     got: snapshot({totals: {lines: {percent: 89.4}},
                    files: [{file: "src/a.rs", lines: {percent: 90},
                             functions: {percent: 84.5}},
                            {file: "protocol/src/b.rs", lines: {percent: 97.2},
                             functions: {percent: 100}}]}),
     want: {lines: 894, files: {"protocol/src/b.rs": [972, 1000],
                                "src/a.rs": [900, 845]}}},

    {name: "the summary of an llvm-cov report is relative and least covered first",
     got: {data: [{totals: {lines: {covered: 9, count: 10, percent: 90},
                            functions: {covered: 1, count: 1, percent: 100},
                            regions: {covered: 3, count: 4, percent: 75}},
                   files: [{filename: "/w/src/a.rs",
                            summary: {lines: {covered: 9, count: 9, percent: 100},
                                      functions: {covered: 1, count: 1, percent: 100},
                                      regions: {covered: 3, count: 3, percent: 100}}},
                           {filename: "/w/src/b.rs",
                            summary: {lines: {covered: 0, count: 1, percent: 0},
                                      functions: {covered: 0, count: 0, percent: 0},
                                      regions: {covered: 0, count: 1, percent: 0}}}]}]}
          | summary("/w/"; 0; ""),
     want: {status: 0,
            totals: {lines: {covered: 9, count: 10, percent: 90},
                     functions: {covered: 1, count: 1, percent: 100},
                     regions: {covered: 3, count: 4, percent: 75}},
            files: [{file: "src/b.rs",
                     lines: {covered: 0, count: 1, percent: 0},
                     functions: {covered: 0, count: 0, percent: 0},
                     regions: {covered: 0, count: 1, percent: 0}},
                    {file: "src/a.rs",
                     lines: {covered: 9, count: 9, percent: 100},
                     functions: {covered: 1, count: 1, percent: 100},
                     regions: {covered: 3, count: 3, percent: 100}}],
            log: null, blocked: false}},

    {name: "check holds a summary to a baseline and reports both totals",
     got: {totals: {lines: {percent: 89.3}},
           files: [{file: "src/a.rs", lines: {percent: 90}, functions: {percent: 85}}]}
          | check({lines: 894, files: {"src/a.rs": [900, 850]}}),
     want: {blocked: true,
            violations: [{file: null, metric: "lines", limit: 89.4, current: 89.3}],
            lines: {baseline: 89.4, current: 89.3}}},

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
