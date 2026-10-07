# proptests.jq — the pure half of the codec property gate.
#
# $registry is keyed by workspace-relative path, "FILE::TYPE", and
# names, for every codec tools/proptests-codecs.yml finds, the test
# that shows it round-trips and the test that shows it never panics
# on bytes it did not write: {round_trip, never_panics}, or
# {covered_by} for a part a whole codec's properties exercise, or
# {decode_only, never_panics} for a decoder nothing here encodes for, or
# {not_a_codec} with the reason the rule found it anyway.  $codecs is
# what the rule finds, $tests what nextest lists ("binary test"), and
# $cases the case count of every proptest configuration in a property
# file.

def floor: 1024;

def check($registry; $codecs; $tests; $cases):
  def tested($entry):
    $entry.never_panics != null and ($entry.round_trip != null or $entry.decode_only != null);
  [ ($codecs - ($registry | keys))[] | {codec: ., problem: "not registered"} ]
  + [ (($registry | keys) - $codecs)[] | {codec: ., problem: "no such codec"} ]
  + [ $registry | to_entries[] | select(.key as $k | $codecs | index($k)) | .key as $codec
      | .value as $entry
      | if $entry.not_a_codec != null then empty
        elif $entry.covered_by != null then
          select(tested($registry[$entry.covered_by] // {}) | not)
          | {codec: $codec,
             problem: "covered by \($entry.covered_by), which is not tested"}
        else
          ((if $entry.decode_only != null then ["never_panics"] else ["round_trip", "never_panics"] end)[]
           | select($entry[.] == null)
           | {codec: $codec, problem: "no \(.) property"}),
          ([$entry.round_trip, $entry.never_panics][]
           | select(. as $test | $test != null and ($tests | index($test) | not))
           | {codec: $codec, problem: "no test \(.)"})
        end ]
  + [ $cases[] | select(.cases < floor)
      | {codec: null, problem: "\(.file) runs \(.cases) cases, fewer than \(floor)"} ]
  | {blocked: (length > 0), codecs: ($registry | length), problems: .};

# $registry narrowed to the codecs in files under $roots, the src/
# directories of the crates the gate scans.
def scoped($registry; $roots):
  $registry | with_entries(select(.key as $k | any($roots[]; . as $r | $k | startswith($r + "/"))));
