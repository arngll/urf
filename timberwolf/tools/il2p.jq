def valid:
  (.differential.mismatches | type == "array")
  and (.sweep.steps | type == "array" and length > 0
       and all(.[]; (.ber | type == "string") and (.il2p_test_only | type == "number")));
(if valid then
   [.differential.mismatches[] | "mismatch: \(.class) \(.faults | join(", ")): \(.packet)"]
   + [.sweep.steps[] | select(.il2p_test_only > 0)
      | "ber \(.ber): il2p-test alone decoded \(.il2p_test_only)"]
 else ["invalid il2p report"] end) as $violations
| {blocked: ($violations | length > 0), violations: $violations} + .
