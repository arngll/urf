# mutants.jq — the names mutants.sh gives mutants, which
# tools/mutants-baseline.json and tools/mutants-allowed.json are keyed
# on.
#
# A mutant is named as cargo-mutants names it, less its line and
# column, so that edits elsewhere in a file do not rename it; and by
# the line as the mutant changes it, so that two mutants of one name in
# one function (the same operator replaced at two places) are two
# names, and an allow covers the mutant it argues for and no other.

# The name of a mutant in cargo-mutants' mutants.json.
def key:
  (.name | sub(":[0-9]+:[0-9]+:"; ":"))
  + ": "
  + (.diff | split("\n") | .[2:] | map(select(startswith("+"))) | first | .[1:] | trim);

# The names of the mutants cargo-mutants names in the input, a list
# of its names, looked up in $mutants, its mutants.json.
def named($mutants):
  ($mutants | map({(.name): key}) | add) as $by
  | map($by[.]);
