# bench.jq — the calculations of the real-time check, tools/bench.sh.
#
# A receiver's real-time margin is the seconds of signal it processes in
# one second: the number of samples in one pass of its benchmark, divided
# by the sample rate and by the pass's mean time.  twmodem's realtime
# bench names each benchmark realtime/RECEIVER/SAMPLE_RATE and counts its
# throughput in samples, so criterion's benchmark.json and
# estimates.json give all three.  tools/bench-test.sh specifies it.

# How far below its baseline a margin may fall before the check blocks.
def tolerance: 0.10;

def round2: . * 100 | round / 100;

# One benchmark's margin, from criterion's {benchmark, estimates}: the
# point estimate, and the margins at the two bounds of the mean time's
# 95% confidence interval (the longer time gives the lower margin).
def margin:
  (.benchmark.throughput.Elements / (.benchmark.value_str | tonumber)) as $seconds
  | .estimates.mean as $mean
  | {name: .benchmark.function_id,
     margin: ($seconds / ($mean.point_estimate / 1e9)),
     low: ($seconds / ($mean.confidence_interval.upper_bound / 1e9)),
     high: ($seconds / ($mean.confidence_interval.lower_bound / 1e9))};

# Compares $measured, [{name, margin, low, high}], with $machine's entry
# in $baseline, {MACHINE: {cpu, margins: {RECEIVER: margin}}}.  A
# receiver regresses when even the high end of its interval is more
# than tolerance below its baseline, so that the machine's noise is
# allowed for by criterion's statistics and not by running again.  A
# machine with no baseline, or with one recorded on another CPU, blocks,
# because there is nothing to compare with until --rebaseline records
# one.
def check($measured; $baseline; $machine; $cpu):
  ($baseline[$machine]) as $entry
  | ($measured | map({key: .name, value: (. | del(.name) | map_values(round2))}) | from_entries)
      as $margins
  | if $entry == null then
      {machine: $machine, cpu: $cpu, margins: $margins, blocked: true,
       problem: "no baseline for \($machine); record one with tools/bench.sh --rebaseline"}
    elif $entry.cpu != $cpu then
      {machine: $machine, cpu: $cpu, margins: $margins, blocked: true,
       problem: "the baseline for \($machine) was recorded on \($entry.cpu); record one with tools/bench.sh --rebaseline"}
    else
      ($entry.margins) as $base
      | [$measured[] | select($base[.name] != null)
         | select(.high < $base[.name] * (1 - tolerance))
         | {name, baseline: $base[.name], margin: (.margin | round2), high: (.high | round2)}]
        as $regressed
      | ([$base | keys[] | select(. as $n | $measured | map(.name) | index($n) | not)]) as $missing
      | ([$measured[].name | select($base[.] == null)]) as $unlisted
      | {machine: $machine, cpu: $cpu, margins: $margins,
         regressed: $regressed, missing: $missing, unlisted: $unlisted,
         blocked: (($regressed + $missing + $unlisted | length) > 0)}
    end;

# $baseline with $machine's entry set to the point estimates measured.
def rebaseline($measured; $baseline; $machine; $cpu; $conditions):
  $baseline
  | .[$machine] = {cpu: $cpu, conditions: $conditions,
                   margins: ($measured | map({key: .name, value: (.margin | round2)})
                             | from_entries)};

def median:
  sort | length as $n
  | if $n == 0 then null
    elif $n % 2 == 1 then .[($n - 1) / 2]
    else (.[$n / 2 - 1] + .[$n / 2]) / 2
    end;

def conditions($core; $governor; $epp; $sensor; $millidegrees; $load):
  def text: if . == "" then null else . end;
  {core: $core, governor: ($governor | text), epp: ($epp | text),
   temperature: (if $sensor == "" then null
                 else {sensor: $sensor, before: ($millidegrees | tonumber / 1000)} end),
   load: {before: ($load | tonumber + 0)}};

def measured($millidegrees; $load; $khz):
  (if .temperature == null then . else .temperature.after = ($millidegrees | tonumber / 1000) end)
  | .load.after = ($load | tonumber + 0)
  | .frequency_mhz = ($khz | split("\n") | map(select(length > 0) | tonumber) | median
                      | if . == null then null else . / 1000 | round end);

def refusal($max_load; $max_tctl):
  if .load.before > $max_load then
    "too busy to measure: load \(.load.before) is above \($max_load)"
  elif .temperature != null and .temperature.before > $max_tctl then
    "too hot to measure: \(.temperature.sensor) \(.temperature.before) C is above \($max_tctl) C"
  else null
  end;
