#!/bin/sh
# tla-test.sh — specification for the TLA+ check in tla.jq: how TLC's
# output is turned into a result, and how the check decides from the
# manifest, the recorded results and the files on disk, for every
# project's docs/<project>/formal and for a single model.  Each case
# states the exact result.  Emits JSON; exit 0 = every case holds,
# exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

report=$(jq -nc -L tools '
  include "tla";
  def lines: join("\n");
  def holds: {spec: "s", expect: "holds"};
  def result($outcome): {tla: "t1", cfg: "c1", tlc: "2.19",
                         outcome: $outcome, invariant: null,
                         generated: 5, distinct: 4, depth: 2, seconds: 1};
  def disk: {"a.cfg": {tla: "t1", cfg: "c1"}};
  [
    {name: "configurations run quickest first by their last run, those never run last",
     got: ["d/long.cfg", "d/new.cfg", "e/quick.cfg", "d/mid.cfg", "d/quick.cfg"]
          | quickest_first({"d/long.cfg": 5840, "d/mid.cfg": 268, "e/quick.cfg": 9,
                            "d/quick.cfg": 9}),
     want: ["d/quick.cfg", "e/quick.cfg", "d/mid.cfg", "d/long.cfg", "d/new.cfg"]},

    {name: "a completed search holds",
     got: ["TLC2 Version 2.19 of 08 August 2024 (rev: 5a47802)",
           "Model checking completed. No error has been found.",
           "172584 states generated, 151776 distinct states found, 0 states left on queue.",
           "The depth of the complete state graph search is 3."]
          | lines | parse(0; []),
     want: {tlc: "2.19", outcome: "holds", invariant: null,
            generated: 172584, distinct: 151776, depth: 3}},

    {name: "an invariant violation names the invariant",
     got: ["TLC2 Version 2.19 of 08 August 2024 (rev: 5a47802)",
           "Error: Invariant DeliveredInOrder is violated.",
           "Error: The behavior up to this point is:",
           "499841 states generated, 139830 distinct states found, 85539 states left on queue.",
           "The depth of the complete state graph search is 13."]
          | lines | parse(12; []),
     want: {tlc: "2.19", outcome: "violates", invariant: "DeliveredInOrder",
            generated: 499841, distinct: 139830, depth: 13}},

    {name: "an action property violation names the property",
     got: ["TLC2 Version 2.19 of 08 August 2024 (rev: 5a47802)",
           "Error: Action property NothingAfterFq is violated.",
           "Error: The behavior up to this point is:",
           "2 states generated, 2 distinct states found, 0 states left on queue.",
           "The depth of the complete state graph search is 2."]
          | lines | parse(13; ["Grows", "NothingAfterFq"]),
     want: {tlc: "2.19", outcome: "violates", invariant: "NothingAfterFq",
            generated: 2, distinct: 2, depth: 2}},

    {name: "a violated temporal property is named when the config checks only it",
     got: ["TLC2 Version 2.19 of 08 August 2024 (rev: 5a47802)",
           "Error: Temporal properties were violated.",
           "20 states generated, 10 distinct states found, 0 states left on queue."]
          | lines | parse(13; ["EverySessionEnds"]),
     want: {tlc: "2.19", outcome: "violates", invariant: "EverySessionEnds",
            generated: 20, distinct: 10, depth: null}},

    {name: "a violated temporal property among several is not named",
     got: ["TLC2 Version 2.19 of 08 August 2024 (rev: 5a47802)",
           "Error: Temporal properties were violated.",
           "20 states generated, 10 distinct states found, 0 states left on queue."]
          | lines | parse(13; ["EverySessionEnds", "EveryQueuedMessageSettles"]),
     want: {tlc: "2.19", outcome: "violates", invariant: "temporal properties",
            generated: 20, distinct: 10, depth: null}},

    {name: "anything else is an error",
     got: ["TLC2 Version 2.19 of 08 August 2024 (rev: 5a47802)",
           "Error: Missing input TLA+ module."] | lines | parse(1; []),
     want: {tlc: "2.19", outcome: "error", invariant: null,
            generated: null, distinct: null, depth: null}},

    {name: "a config names its properties",
     got: ["\\* SPDX-License-Identifier: ISC",
           "CONSTANTS",
           "    Batch = 2",
           "SPECIFICATION Spec",
           "INVARIANTS",
           "    TypeOK",
           "PROPERTIES",
           "    EverySessionEnds \\* the hang-up",
           "    EveryQueuedMessageSettles",
           "PROPERTY NothingAfterFq",
           "CHECK_DEADLOCK FALSE"] | lines | properties,
     want: ["EverySessionEnds", "EveryQueuedMessageSettles", "NothingAfterFq"]},

    {name: "a config with no properties names none",
     got: ["SPECIFICATION Spec", "INVARIANT TypeOK"] | lines | properties,
     want: []},

    {name: "a current result with its expected outcome passes",
     got: check({"a.cfg": holds}; {"a.cfg": result("holds")}; disk),
     want: {blocked: false, configs: 1, problems: []}},

    {name: "an expected violation must name the expected invariant",
     got: check({"a.cfg": {spec: "s", expect: "violates", invariant: "P"},
                 "b.cfg": {spec: "s", expect: "violates", invariant: "P"}};
                {"a.cfg": (result("violates") | .invariant = "P"),
                 "b.cfg": (result("violates") | .invariant = "Q")};
                {"a.cfg": {tla: "t1", cfg: "c1"}, "b.cfg": {tla: "t1", cfg: "c1"}}),
     want: {blocked: true, configs: 2, problems: [
       {config: "b.cfg", problem: "unexpected",
        expected: {outcome: "violates", invariant: "P"},
        got: {outcome: "violates", invariant: "Q"}}]}},

    {name: "an expected temporal violation must name the expected property",
     got: check({"a.cfg": {spec: "s", expect: "violates", invariant: "EverySessionEnds"}};
                {"a.cfg": (result("violates") | .invariant = "temporal properties")}; disk),
     want: {blocked: true, configs: 1, problems: [
       {config: "a.cfg", problem: "unexpected",
        expected: {outcome: "violates", invariant: "EverySessionEnds"},
        got: {outcome: "violates", invariant: "temporal properties"}}]}},

    {name: "a model that stops catching its seeded bug blocks",
     got: check({"a.cfg": {spec: "s", expect: "violates", invariant: "P"}};
                {"a.cfg": result("holds")}; disk),
     want: {blocked: true, configs: 1, problems: [
       {config: "a.cfg", problem: "unexpected",
        expected: {outcome: "violates", invariant: "P"},
        got: {outcome: "holds", invariant: null}}]}},

    {name: "a model is read without its comments, trailing blanks and empty lines",
     got: ["---- MODULE m ----",
           "\\* What m is about.",
           "",
           "Said == \"a \\* b\"   \\* a mark inside a string is no comment",
           "Next ==",
           "    /\\ x = 1\t",
           "    \\* and nothing else",
           "===="] | lines | without_comments,
     want: ["---- MODULE m ----",
            "Said == \"a \\* b\"",
            "Next ==",
            "    /\\ x = 1",
            "===="] | lines},

    {name: "comments written again and wrapped differently leave the same text",
     got: [(["\\* One line of comment.", "A == 1"] | lines | without_comments),
           (["\\* One line of", "\\* comment, longer now.", "", "A == 1  \\* noted"]
            | lines | without_comments)],
     want: ["A == 1", "A == 1"]},

    {name: "an edited spec or config makes its result stale",
     got: check({"a.cfg": holds, "b.cfg": holds};
                {"a.cfg": result("holds"), "b.cfg": result("holds")};
                {"a.cfg": {tla: "t2", cfg: "c1"}, "b.cfg": {tla: "t1", cfg: "c2"}}),
     want: {blocked: true, configs: 2, problems: [
       {config: "a.cfg", problem: "stale", expected: null, got: null},
       {config: "b.cfg", problem: "stale", expected: null, got: null}]}},

    {name: "a config with no result, none in the manifest, or none on disk blocks",
     got: check({"a.cfg": holds, "gone.cfg": holds};
                {"gone.cfg": result("holds")};
                {"a.cfg": {tla: "t1", cfg: "c1"}, "new.cfg": {tla: "t1", cfg: "c1"}}),
     want: {blocked: true, configs: 2, problems: [
       {config: "a.cfg", problem: "no result", expected: null, got: null},
       {config: "gone.cfg", problem: "not on disk", expected: null, got: null},
       {config: "new.cfg", problem: "not in the manifest", expected: null, got: null}]}},

    {name: "a result TLC could not finish blocks",
     got: check({"a.cfg": holds}; {"a.cfg": result("error")}; disk),
     want: {blocked: true, configs: 1, problems: [
       {config: "a.cfg", problem: "unexpected",
        expected: {outcome: "holds", invariant: null},
        got: {outcome: "error", invariant: null}}]}},

    {name: "no configs at all pass",
     got: check({}; {}; {}),
     want: {blocked: false, configs: 0, problems: []}},

    {name: "every formal directory is checked, its problems named by path",
     got: check_all([
       {dir: "docs/a/formal", manifest: {"x.cfg": holds}, results: {"x.cfg": result("holds")},
        disk: {"x.cfg": {tla: "t1", cfg: "c1"}}},
       {dir: "docs/b/formal", manifest: {"x.cfg": holds}, results: {},
        disk: {"x.cfg": {tla: "t1", cfg: "c1"}}}]),
     want: {blocked: true, configs: 2, problems: [
       {config: "docs/b/formal/x.cfg", problem: "no result", expected: null, got: null}]}},

    {name: "no formal directories pass",
     got: check_all([]),
     want: {blocked: false, configs: 0, problems: []}},

    {name: "a model narrows to its configs, listed or named after it",
     got: {dir: "d",
           manifest: {"m.cfg": {spec: "m", expect: "holds"},
                      "m_bug.cfg": {spec: "m", expect: "violates", invariant: "P"},
                      "m_other.cfg": {spec: "other", expect: "holds"},
                      "n.cfg": {spec: "n", expect: "holds"}},
           results: {},
           disk: {"m.cfg": {}, "m_bug.cfg": {}, "m_other.cfg": {}, "m_new.cfg": {},
                  "n.cfg": {}, "mx.cfg": {}}}
          | narrow(["m"]) | {manifest: (.manifest | keys), disk: (.disk | keys)},
     want: {manifest: ["m.cfg", "m_bug.cfg"], disk: ["m.cfg", "m_bug.cfg", "m_new.cfg"]}},

    {name: "a trace becomes the module ax25_trace_data",
     got: trace_module([{e: "start", link: "Disconnected"},
                        {e: "Ua", link: "Connected", m: 8, vs: 0, rxb: false, rej: true}]),
     want: (["---- MODULE ax25_trace_data ----",
             "EXTENDS Sequences",
             "Trace == <<",
             "    [e |-> \"start\", link |-> \"Disconnected\"],",
             "    [e |-> \"Ua\", link |-> \"Connected\", m |-> 8, vs |-> 0, rxb |-> FALSE, rej |-> TRUE]",
             ">>",
             "====", ""] | lines)},

    {name: "a trace configuration takes the modulus of the link that came up and the largest window",
     got: trace_config({n2: 10, modulus: 128};
                       [{link: "Disconnected"}, {link: "Connected", m: 8, ws: 4},
                        {link: "Connected", m: 8, ws: 2}]),
     want: (["CONSTANTS",
             "    Modulus = 8",
             "    MaxWindowSize = 4",
             "    MaxRetries = 10",
             "    MaxFrames = 1000000",
             "    MaxDecompressBuf = 1",
             "    UpCapacity = 2",
             "    AnswersCrossingDisc = TRUE",
             "    BoundReestablish = TRUE",
             "    RecallsUnacknowledged = TRUE",
             "    MaxHidden = 7",
             "INIT TraceInit",
             "NEXT TraceNext",
             "VIEW TraceView",
             "CONSTRAINT TraceConstraint",
             "INVARIANT TraceComplete", ""] | lines)},

    {name: "a trace whose link never came up takes the modulus of its header and a window of 1",
     got: trace_config({n2: 3, modulus: 128}; [{link: "Disconnected"}])
          | split("\n") | .[1:3],
     want: ["    Modulus = 128", "    MaxWindowSize = 1"]},

    {name: "a trace TLC matched to its end is accepted",
     got: ["Error: Invariant TraceComplete is violated.",
           "Error: The behavior up to this point is:"] | lines | trace_verdict(12),
     want: "accepted"},

    {name: "a trace TLC could not match to its end is rejected",
     got: ["Model checking completed. No error has been found.",
           "650 states generated, 137 distinct states found, 0 states left on queue."]
          | lines | trace_verdict(0),
     want: "rejected"},

    {name: "a trace TLC could not decide is an error",
     got: ["Error: Successor state is not completely specified by action TraceNext."]
          | lines | trace_verdict(12),
     want: "error"},

    {name: "no model narrows to nothing",
     got: {dir: "d", manifest: {"m.cfg": holds}, results: {}, disk: {"m.cfg": {}}} | narrow([])
          | {manifest: (.manifest | keys), disk: (.disk | keys)},
     want: {manifest: ["m.cfg"], disk: ["m.cfg"]}}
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
