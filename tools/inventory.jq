# inventory.jq — what a gate ran, held to the inventory checked in
# beside it, so that a loom model or Kani harness deleted, renamed or
# failing blocks as surely as one that never ran.  tools/loom.sh and
# tools/kani.sh use it; tools/inventory-test.sh specifies it.

# `inventory` is the names that must run; `found` is [{name, ok}] as
# the gate ran them.  Blocked on a listed name that did not run, one
# that ran and is not listed, one that failed, or an empty inventory.
def compare(inventory; found):
  (found | map(.name)) as $names
  | {listed: (inventory | length),
     missing: [inventory[] | select(IN($names[]) | not)],
     unlisted: [$names[] | select(IN(inventory[]) | not)],
     failed: [found[] | select(.ok | not) | .name]}
  | .blocked = (.listed == 0 or (.missing + .unlisted + .failed | length > 0))
  | {blocked, listed, missing, unlisted, failed};
