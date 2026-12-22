# inventory.jq — compares what a check ran with the inventory checked in
# beside it, so that a loom model or Kani harness that was deleted or
# renamed blocks just as one that failed does.  tools/loom.sh and
# tools/kani.sh use it; tools/inventory-test.sh specifies it.

# `inventory` is the list of names that must run, and `found` is what the
# check ran, as [{name, ok}].  The result is blocked when a listed name
# did not run, when one that ran is not listed or failed, and when the
# inventory is empty.
def compare(inventory; found):
  (found | map(.name)) as $names
  | {listed: (inventory | length),
     missing: [inventory[] | select(IN($names[]) | not)],
     unlisted: [$names[] | select(IN(inventory[]) | not)],
     failed: [found[] | select(.ok | not) | .name]}
  | .blocked = (.listed == 0 or (.missing + .unlisted + .failed | length > 0))
  | {blocked, listed, missing, unlisted, failed};
