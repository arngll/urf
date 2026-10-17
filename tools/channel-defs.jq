def z: 3;
def natural: type == "number" and . >= 0 and floor == .;
def frames: type == "array" and all(.[]; type == "string" and test("^([0-9a-f]{2})+$"));
def seeds: type == "array" and length > 1 and all(.[]; natural) and length == (unique | length);
def parameters:
  type == "object" and has("snr_db") and
  (.snr_db == null or (.snr_db | type == "number")) and
  (.frequency_hz | type == "number") and (.drift_ppm | type == "number") and
  (.deemphasis | type == "boolean");
def common:
  type == "object" and (.parameters | parameters) and
  (.sent | frames and length > 0 and length == (unique | length));
def baseline:
  type == "object" and (.seeds | seeds) and ((.seeds | length) as $seeds |
   (.cases | type == "object" and length > 0 and all(.[]; common and
    (.minimum | natural) and .minimum <= (.sent | length) * $seeds and
    ((.wrong // 0) | natural) and
    (.sigma | type == "number" and . >= 0))));
def current:
  type == "object" and (.seeds | seeds) and ((.seeds | length) as $seeds |
   (.cases | type == "object" and all(.[]; common and
    (.decoded | type == "array" and length == $seeds and all(.[]; frames)))));
def allowed_valid:
  type == "array" and all(.[]; type == "object"
    and (.case | type == "string") and ([.hex] | frames) and (.reason | type == "string"));
def header_only: length <= 32;
def wrong_header_only:
  if .parameters.framing == "il2p"
  then .sent as $sent | .decoded | map(unique | map(select(header_only and (. as $frame | $sent | index($frame)) == null)))
  else .decoded | map([]) end;
def wrong: wrong_header_only | map(length) | add;
def counts: .sent as $sent | .decoded | map(unique | map(select(. as $frame | $sent | index($frame))) | length);
def total: counts | add;
def sigma: counts | (add / length) as $mean |
  map((. - $mean) * (. - $mean)) | add / (length - 1) | sqrt;
def spread($seeds): z * (2 * $seeds * . | sqrt) | ceil;
def variance($seeds): if .sigma > 0 then .sigma * .sigma else 1 / $seeds end;
def clean:
  .snr_db == null and .frequency_hz == 0 and .drift_ppm == 0 and .deemphasis == false;
def noisy($seeds):
  [.baseline.cases | to_entries[] | select(.value.sigma > 0)] as $noisy |
  if $noisy == [] then empty else
    ($noisy | map(.value.minimum) | add) as $minimum |
    ($noisy | map(.value.sigma * .value.sigma) | add | spread($seeds)) as $spread |
    (. as $data | $noisy | map($data.current.cases[.key] | total) | add) as $total |
    if $total < $minimum - $spread
      then "noisy cases: count \($total) below \($minimum - $spread)" else empty end
  end;
def misdecoded:
  (.baseline.cases | map(.wrong // 0) | add) as $allowed |
  (.current.cases | map(wrong) | add) as $wrong |
  if $wrong > $allowed
    then "wrong header-only frames: total \($wrong) above \($allowed)" else empty end;
def violations:
  . as $data |
  (.allowed // []) as $allowed |
  if ((.baseline | baseline) and (.current | current) and ($allowed | allowed_valid)) | not
  then ["invalid channel report"]
  elif .baseline.seeds != .current.seeds then ["seeds changed"]
  elif (.baseline.cases | keys) != (.current.cases | keys) then ["case set changed"]
  else (.baseline.seeds | length) as $seeds |
    [.baseline.cases | to_entries[] | .key as $case | .value as $base |
    $data.current.cases[$case] as $actual |
    if $base.parameters != $actual.parameters then "\($case): parameters changed"
    elif ($base.sent | sort) != ($actual.sent | sort) then "\($case): transmitted frames changed"
    else ($actual | total) as $total |
      ($base.minimum - ($base | variance($seeds) | spread($seeds))) as $bound |
      (($actual.sent | length) * $seeds) as $every |
      (if $total < $bound then "\($case): count \($total) below \($bound)" else empty end),
      ($actual.decoded | add | unique[] | select(. as $frame | ($actual.sent | index($frame)) == null)
        | select(. as $frame | $actual | wrong_header_only | add | index($frame) | not)
        | select(. as $frame | any($allowed[]; .case == $case and .hex == $frame) | not) |
        "\($case): unexpected frame \(.)"),
      (if ($actual.parameters | clean) and $total != $every
        then "\($case): clean control recovered \($total) of \($every)"
        else empty end)
    end] + [noisy($seeds)] + [misdecoded] + [$allowed[] | .case as $case | .hex as $hex
      | select([$data.current.cases[$case].decoded[]?[] | select(. == $hex)] | length == 0)
      | "\($case): allowed frame \($hex) no longer decoded"]
  end;
def kept_minimum($old; $counted):
  if $old == null or $old.sent != .sent then $counted
  else [$old.minimum // 0, $counted] | max end;
