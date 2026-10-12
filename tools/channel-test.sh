#!/bin/sh
cd "$(dirname "$0")/.." || exit 1

specs=$(jq -nc '
  def sent: ["0a01", "0a02", "0a03", "0a04", "0a05", "0a06"];
  def seeds: [1, 2, 3, 4];
  def parameters($framing):
    {snr_db: 6, frequency_hz: 0, drift_ppm: 0, deemphasis: false, framing: $framing};
  def base($framing; $minimum; $sigma; $wrong):
    {parameters: parameters($framing), sent: sent, minimum: $minimum, sigma: $sigma, wrong: $wrong};
  def base($minimum; $sigma): base("hdlc"; $minimum; $sigma; 0);
  def measured($framing; $lost; $extra):
    {parameters: parameters($framing), sent: sent,
     decoded: [range(0; 4) as $seed | sent[$lost[$seed]:] + $extra[$seed]]};
  def measured($lost): measured("hdlc"; $lost; [[], [], [], []]);
  def input($baseline; $current):
    {baseline: {seeds: seeds, cases: $baseline}, current: {seeds: seeds, cases: $current},
     allowed: []};
  [
    {name: "a case that decoded every frame at every seed holds when it loses five",
     input: input({a: base(24; 0)}; {a: measured([2, 0, 3, 0])}),
     want: []},

    {name: "a case that decoded every frame at every seed blocks when it loses six",
     input: input({a: base(24; 0)}; {a: measured([2, 1, 3, 0])}),
     want: ["a: count 18 below 19"]},

    {name: "a case that never decoded holds at zero",
     input: input({a: base(0; 0)}; {a: measured([6, 6, 6, 6])}),
     want: []},

    {name: "a case with sigma 0 is bounded as one whose seeds lost one frame once",
     input: input({a: base(24; 0), b: base(24; 0.5)};
                  {a: measured([0, 6, 0, 0]), b: measured([0, 0, 6, 0])}),
     want: ["a: count 18 below 19", "b: count 18 below 19", "noisy cases: count 18 below 19"]},

    {name: "a case with sigma above 0 keeps its own bound",
     input: input({b: base(24; 0.3)}; {b: measured([1, 1, 1, 1])}),
     want: ["b: count 20 below 21", "noisy cases: count 20 below 21"]},

    {name: "a case with sigma above 0 holds at its own bound",
     input: input({b: base(24; 0.3)}; {b: measured([1, 1, 1, 0])}),
     want: []},

    {name: "a header-only wrong frame that moves to an IL2P case allowed none holds",
     input: input({a: base("il2p"; 24; 0; 1), b: base("il2p"; 24; 0; 0)};
                  {a: measured("il2p"; [0, 0, 0, 0]; [[], [], [], []]),
                   b: measured("il2p"; [0, 0, 0, 0]; [[], ["0b01"], [], []])}),
     want: []},

    {name: "header-only wrong frames above the baseline total over every IL2P case block",
     input: input({a: base("il2p"; 24; 0; 1), b: base("il2p"; 24; 0; 0)};
                  {a: measured("il2p"; [0, 0, 0, 0]; [["0b02"], [], [], []]),
                   b: measured("il2p"; [0, 0, 0, 0]; [[], ["0b01"], [], []])}),
     want: ["wrong header-only frames: total 2 above 1"]},

    {name: "header-only wrong frames are counted per seed",
     input: input({a: base("il2p"; 24; 0; 1)};
                  {a: measured("il2p"; [0, 0, 0, 0]; [["0b01"], ["0b01"], [], []])}),
     want: ["wrong header-only frames: total 2 above 1"]},

    {name: "an unsent short frame outside IL2P is unexpected",
     input: input({a: base(24; 0)}; {a: measured("hdlc"; [0, 0, 0, 0]; [["0b01"], [], [], []])}),
     want: ["a: unexpected frame 0b01"]}
  ]')

report=$(printf '%s\n' "$specs" | jq -c '.[]' | while IFS= read -r spec; do
  got=$(printf '%s' "$spec" | jq -c '.input' | jq -L tools -cs -f tools/channel.jq)
  jq -nc --argjson spec "$spec" --argjson got "$got" \
    '{name: $spec.name, got: $got.violations, want: $spec.want}'
done | jq -sc '
  map(select(.got != .want)) as $failures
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
