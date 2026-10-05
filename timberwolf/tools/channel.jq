def natural: type == "number" and . >= 0 and floor == .;
def frames: type == "array" and all(.[]; type == "string" and test("^([0-9a-f]{2})+$"));
def parameters:
  type == "object" and has("snr_db") and
  (.snr_db == null or (.snr_db | type == "number")) and
  (.frequency_hz | type == "number") and (.drift_ppm | type == "number") and
  (.deemphasis | type == "boolean");
def common:
  type == "object" and (.parameters | parameters) and
  (.sent | frames and length > 0 and length == (unique | length));
def baseline:
  type == "object" and (.seed | natural) and
  (.cases | type == "object" and length > 0 and all(.[]; common and
    (.minimum | natural) and .minimum <= (.sent | length)));
def current:
  type == "object" and (.seed | natural) and
  (.cases | type == "object" and all(.[]; common and (.decoded | frames)));
def clean:
  .snr_db == null and .frequency_hz == 0 and .drift_ppm == 0 and .deemphasis == false;
def violations:
  . as $data |
  if ((.baseline | baseline) and (.current | current)) | not then ["invalid channel report"]
  elif .baseline.seed != .current.seed then ["seed changed"]
  elif (.baseline.cases | keys) != (.current.cases | keys) then ["case set changed"]
  else [.baseline.cases | to_entries[] | .key as $case | .value as $base |
    $data.current.cases[$case] as $actual |
    if $base.parameters != $actual.parameters then "\($case): parameters changed"
    elif ($base.sent | sort) != ($actual.sent | sort) then "\($case): transmitted frames changed"
    else ($actual.decoded | unique) as $frames |
      (if ($frames | length) < $base.minimum
        then "\($case): count \($frames | length) below \($base.minimum)" else empty end),
      ($frames[] | select(. as $frame | ($actual.sent | index($frame)) == null) |
        "\($case): unexpected frame \(.)"),
      (if ($actual.parameters | clean) and ($frames | length) != ($actual.sent | length)
        then "\($case): clean control recovered \($frames | length) of \($actual.sent | length)"
        else empty end)
    end] end;
if length == 1 then .[0] else {} end |
(try violations catch ["invalid channel report"]) as $violations |
{blocked: ($violations | length > 0), violations: $violations,
 counts: (try (.current.cases | map_values(.decoded | unique | length)) catch {})}
