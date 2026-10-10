include "channel-defs";
if length == 1 then .[0] else {} end |
(try violations catch ["invalid channel report"]) as $violations |
{blocked: ($violations | length > 0), violations: $violations,
 counts: (try (.current.cases | map_values(total)) catch {}),
 sigma: (try (.current.cases | map_values(sigma)) catch {}),
 wrong: (try (.current.cases | map_values(wrong)) catch {})}
