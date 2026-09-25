def frame_set: type == "array" and all(.[]; type == "string" and test("^([0-9a-f]{2})+$"));
def nonblank: type == "string" and test("[^[:space:]]");
def reviewed_frames($track; $sha256):
  [(.reviews // [])[] |
    select(.track == $track and .sha256 == $sha256) |
    select((.reviewed_by | nonblank) and (.evidence | nonblank)) |
    .hex | select([.] | frame_set)];
def current_valid:
  type == "object" and all(.[];
    (.sha256 | type == "string") and (.frames | type == "object" and length > 0 and all(.[]; frame_set)));
def baseline_valid:
  type == "object" and length > 0 and all(.[];
    (.sha256 | type == "string") and (.counts | type == "object" and length > 0 and all(.[]; type == "number" and . >= 0 and floor == .)));
def reference_valid:
  type == "object" and length > 0 and all(.[];
    (.sha256 | type == "string") and (.frames | frame_set));
def violations:
  . as $data |
  if ((.baseline | baseline_valid) and (.current | current_valid) and (.reference | reference_valid)) | not
  then ["invalid decode report"]
  elif (.baseline | keys) != (.current | keys) or (.baseline | keys) != (.reference | keys)
  then ["track set changed"]
  else [ .baseline | to_entries[] | .key as $track | .value as $base |
    $data.current[$track] as $actual | $data.reference[$track] as $ref |
    if $base.sha256 != $actual.sha256 then "\($track): audio hash changed"
    elif $ref.sha256 != $actual.sha256 then "\($track): reference audio hash differs"
    elif ($base.counts | keys) != ($actual.frames | keys) then "\($track): configuration set changed"
    else $base.counts | to_entries[] | .key as $config | .value as $minimum |
      ($actual.frames[$config] | unique) as $frames |
      (if ($frames | length) < $minimum then "\($track)/\($config): count \($frames | length) below \($minimum)" else empty end),
      (($frames - $ref.frames - ($data | reviewed_frames($track; $actual.sha256)))[] | "\($track)/\($config): unknown frame \(.)")
    end ] end;
if length == 1 then .[0] else {} end |
(try violations catch ["invalid decode report"]) as $violations |
{blocked: ($violations | length > 0), violations: $violations,
 counts: (try (.current | map_values(.frames | map_values(unique | length))) catch {})}
