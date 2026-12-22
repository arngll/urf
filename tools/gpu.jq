# gpu.jq — the comparison of the GPU check, tools/gpu.sh.
#
# $registry maps every shader, by workspace-relative path, to the test
# that shows it agrees with its CPU implementation, named as nextest
# lists it, "BINARY TEST".  $shaders is the list of .wgsl files, and
# $tests the ignored tests that nextest lists.  $adapter is what the
# gpu-adapter binary found (null, or {name, device_type, backend, gpu}).
# $run is tools/test.sh's report of running the ignored tests, or null
# when they were not run or tools/test.sh printed no report.  The tests
# run only on a GPU.  With no adapter, or on a CPU rasterizer, each is
# reported as skipped, not as passed.

def check($registry; $shaders; $tests; $adapter; $run):
  ($adapter.gpu // false) as $ran
  | [$run.tests.failures[]?.name] as $failed
  # Every listed test ran if as many passed and failed as were listed.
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
