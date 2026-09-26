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
    (.sha256 | type == "string") and (.frames | frame_set) and ((.exact // false) | type == "boolean"));
def allowed_valid:
  type == "array" and all(.[]; type == "object"
    and (.track | type == "string") and ([.hex] | frame_set) and (.reason | type == "string"));
def allowed($allowed; $track): .hex as $hex | any($allowed[]; .track == $track and .hex == $hex);
def listed($reference): .hex as $hex | ($reference.frames | index($hex)) != null;
def counted($reference):
  unique_by(.hex) | if $reference.exact // false then map(select(listed($reference))) else . end;
def violations:
  . as $data |
  (.allowed // []) as $allowed |
  if ((.baseline | baseline_valid) and (.current | current_valid) and (.reference | reference_valid)
      and ($allowed | allowed_valid)) | not
  then ["invalid decode report"]
  elif (.baseline | keys) != (.current | keys) or (.baseline | keys) != (.reference | keys)
  then ["track set changed"]
  else [ .baseline | to_entries[] | .key as $track | .value as $base |
    $data.current[$track] as $actual | $data.reference[$track] as $ref |
    if $base.sha256 != $actual.sha256 then "\($track): audio hash changed"
    elif $ref.sha256 != $actual.sha256 then "\($track): reference audio hash differs"
    elif ($base.counts | keys) != ($actual.frames | keys) then "\($track): configuration set changed"
    else $base.counts | to_entries[] | .key as $config | .value as $minimum |
      ($actual.frames[$config] | counted($ref)) as $frames |
      (if ($frames | length) < $minimum then "\($track)/\($config): count \($frames | length) below \($minimum)" else empty end),
      ($actual.frames[$config] | unique | .[] | select(.well_formed | not)
         | select(allowed($allowed; $track) | not)
         | "\($track)/\($config): malformed AX.25 frame \(.hex)"),
      (if $ref.exact // false
       then $actual.frames[$config] | unique_by(.hex) | .[] | select(listed($ref) | not)
         | select(allowed($allowed; $track) | not)
         | "\($track)/\($config): frame absent from the reference \(.hex)"
       else empty end)
    end ] + [ $allowed[] | .track as $track | .hex as $hex
      | select([$data.current[$track].frames[]?[] | select(.hex == $hex)] | length == 0)
      | "\($track): allowed frame \($hex) no longer decoded" ] end;
if length == 1 then .[0] else {} end |
. as $data |
(try violations catch ["invalid decode report"]) as $violations |
{blocked: ($violations | length > 0), violations: $violations,
 improvements: (try [.current | to_entries[] | .key as $track | $data.reference[$track] as $ref |
   select(($ref.exact // false) | not) | .value.frames | to_entries[] |
   .key as $config | (.value | unique_by(.hex))[] | select(.well_formed) |
   select(listed($ref) | not) |
   {track:$track, configuration:$config, hex:.hex}] catch []),
 counts: (try (.current | to_entries | map(.key as $track | .value = (.value.frames
   | map_values(counted($data.reference[$track]) | length))) | from_entries) catch {})}
