# mutants.jq — the names that mutants.sh gives to mutants, which
# tools/mutants-baseline.json and tools/mutants-allowed.json use.
#
# A mutant's name is the one cargo-mutants gives it without the line and
# column, so that edits elsewhere in a file do not rename it, followed by
# the line as the mutant changes it.  With that line, two mutants that
# replace the same operator at two places in one function have different
# names, and an entry in the allow file covers only the mutant whose
# reason it gives.

# The name of a mutant in cargo-mutants' mutants.json.
def key:
  (.name | sub(":[0-9]+:[0-9]+:"; ":"))
  + ": "
  + (.diff | split("\n") | .[2:] | map(select(startswith("+"))) | first | .[1:] | trim);

# The names of the mutants in the input, a list of cargo-mutants' own
# names, looked up in $mutants, its mutants.json.
def named($mutants):
  ($mutants | map({(.name): key}) | add) as $by
  | map($by[.]);
