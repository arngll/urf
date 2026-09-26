def valid:
  .codes | type == "array" and length > 0
    and all(.[]; (.code | type == "string") and (.mismatches | type == "array"));
(if valid then
   [.codes[] | .code as $code | .mismatches[]
    | "mismatch: \($code), \(.errors) errors in \(.received): timberwolf \(.timberwolf), rs-test \(.rs_test)"]
 else ["invalid rs report"] end) as $violations
| {blocked: ($violations | length > 0), violations: $violations} + .
