def frame_set: type == "array" and all(.[]; type == "string" and test("^([0-9a-f]{2})+$"));
def decoded_set: type == "array" and all(.[];
  type == "object" and ([.hex] | frame_set) and (.well_formed | type == "boolean"));
def current_valid:
  type == "object" and all(.[];
    (.sha256 | type == "string") and (.frames | type == "object" and length > 0 and all(.[]; decoded_set)));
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
      ($actual.frames[$config] | unique_by(.hex)) as $frames |
      (if ($frames | length) < $minimum then "\($track)/\($config): count \($frames | length) below \($minimum)" else empty end),
      ($actual.frames[$config] | unique | .[] | select(.well_formed | not) | "\($track)/\($config): malformed AX.25 frame \(.hex)")
    end ] end;
if length == 1 then .[0] else {} end |
. as $data |
(try violations catch ["invalid decode report"]) as $violations |
{blocked: ($violations | length > 0), violations: $violations,
 improvements: (try [.current | to_entries[] | .key as $track | .value.frames | to_entries[] |
   .key as $config | (.value | unique_by(.hex))[] | select(.well_formed) |
   select(.hex as $hex | ($data.reference[$track].frames | index($hex)) == null) |
   {track:$track, configuration:$config, hex:.hex}] catch []),
 counts: (try (.current | map_values(.frames | map_values(unique_by(.hex) | length))) catch {})}
