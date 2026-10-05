// SPDX-License-Identifier: ISC

//! APRS-IS gating rules: RF→IS and IS→RF.
//!
//! Implements the recommended gating rules from the APRS specification.

/// Check if a TNC2 packet from RF should be gated to APRS-IS.
///
/// Returns the gated TNC2 line string, or `None` if it should not be gated.
pub fn gate_rf_to_is(
    source: &str,
    dst: &str,
    path: &[String],
    info: &str,
    my_id: &str,
) -> Option<String> {
    // Don't gate third-party traffic (already came from IS)
    if info.starts_with('}') {
        return None;
    }

    // Don't gate queries
    if info.starts_with('?') {
        return None;
    }

    // Don't gate telemetry definitions (parameter names, units, etc.)
    if info.starts_with(':') {
        let upper = info.to_uppercase();
        if upper.contains(":PARM.")
            || upper.contains(":UNIT.")
            || upper.contains(":EQNS.")
            || upper.contains(":BITS.")
        {
            return None;
        }
    }

    // Build the gated packet with qAR construct
    let mut line = format!("{source}>{dst}");
    for p in path {
        line.push(',');
        line.push_str(p);
    }
    line.push_str(",qAR,");
    line.push_str(my_id);
    line.push(':');
    line.push_str(info);

    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rf_to_is_normal() {
        let result = gate_rf_to_is(
            "W1AW-5",
            "APRS",
            &["WIDE1-1".to_string()],
            "!4200.00N/07200.00W#",
            "N0CALL",
        );
        assert_eq!(result.as_deref(), Some("W1AW-5>APRS,WIDE1-1,qAR,N0CALL:!4200.00N/07200.00W#"));
    }

    #[test]
    fn test_rf_to_is_rejects_third_party() {
        let result = gate_rf_to_is("W1AW", "APRS", &[], "}W2XX>APRS:>status", "N0CALL");
        assert!(result.is_none());
    }

    #[test]
    fn test_rf_to_is_rejects_query() {
        let result = gate_rf_to_is("W1AW", "APRS", &[], "?APRS?", "N0CALL");
        assert!(result.is_none());
    }
}
