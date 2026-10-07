# gpu.jq — the pure half of the GPU gate.
#
# $registry maps every shader, by workspace-relative path, to the test
# that shows it agrees with its CPU implementation, named as nextest
# lists it, "BINARY TEST".  $shaders is the .wgsl files there are,
# $tests the ignored tests nextest lists, $adapter what the probe found
# (null, or {name, device_type, backend, gpu}), and $run tools/test.sh's
# report of running the ignored tests: null when they were not run, or
# when tools/test.sh made no report.  The tests run only on a GPU; on
# none, or on a CPU rasterizer, each is skipped, not passed.

def check($registry; $shaders; $tests; $adapter; $run):
  ($adapter.gpu // false) as $ran
  | [$run.tests.failures[]?.name] as $failed
  # Every listed test ran when the counts add up to the listing.
  | ($run != null and ($run.tests.passed + $run.tests.failed) == ($tests | length)) as $complete
  | def outcome($test):
      ($test | split(" ")[1:] | join(" ")) as $path
      | if ($ran | not) then "skipped"
        elif any($failed[]; endswith("$" + $path)) then "failed"
        elif $complete then "passed"
        else "not run" end;
    ([ ($shaders - ($registry | keys))[] | {shader: ., problem: "no agreement test"} ]
     + [ (($registry | keys) - $shaders)[] | {shader: ., problem: "no such shader"} ]
     + [ $registry | to_entries[] | select(.value as $t | $tests | index($t) | not)
         | {shader: .key, problem: "no test \(.value)"} ]) as $problems
  | ([$tests[] | {key: ., value: outcome(.)}] | from_entries) as $outcomes
  | {adapter: $adapter,
     result: (if ($ran | not) then "skipped"
              elif $run == null or $run.blocked or ($complete | not) then "failed"
              else "passed" end),
     shaders: ($registry | with_entries(.value = {test: .value,
                                                 result: ($outcomes[.value] // "not run")})),
     tests: $outcomes,
     problems: $problems}
  | .blocked = ((.problems | length) > 0 or .result == "failed");
