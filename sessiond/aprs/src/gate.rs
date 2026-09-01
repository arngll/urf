// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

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

/// Check if a TNC2 packet from APRS-IS should be gated to RF.
///
/// `heard_calls` is the set of callsigns recently heard on RF
/// (used for the "heard on RF" check for messages).
///
/// Returns the info field to transmit, or `None` if it should not be gated.
pub fn gate_is_to_rf(
    source: &str,
    _dest: &str,
    path: &[String],
    info: &str,
    heard_calls: &[String],
) -> Option<String> {
    let path_str = path.join(",").to_uppercase();

    // Never gate packets with TCPXX, NOGATE, or RFONLY in the path
    if path_str.contains("TCPXX") || path_str.contains("NOGATE") || path_str.contains("RFONLY") {
        return None;
    }

    // Don't gate third-party traffic
    if info.starts_with('}') {
        return None;
    }

    // Only gate messages to stations heard on RF
    if let Some(msg_part) = info.strip_prefix(':') {
        // Extract addressee from message
        if let Some(colon_pos) = msg_part.find(':') {
            let addressee = msg_part[..colon_pos].trim().to_uppercase();
            if !heard_calls.iter().any(|c| c.to_uppercase() == addressee) {
                return None;
            }
        }
    } else {
        // Don't gate non-message packets from IS to RF
        return None;
    }

    // Wrap in third-party format for RF transmission
    let wrapped = format!(
        "}}{}>{},TCPIP,{}*:{}",
        source,
        _dest,
        path.first().map(|s| s.as_str()).unwrap_or("APRS"),
        info
    );

    Some(wrapped)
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
        assert!(result.is_some());
        let line = result.unwrap();
        assert!(line.contains("qAR,N0CALL"));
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

    #[test]
    fn test_is_to_rf_message_heard() {
        let heard = vec!["W1AW".to_string()];
        let result =
            gate_is_to_rf("W2XX", "APRS", &["TCPIP*".to_string()], ":W1AW     :Hello{123", &heard);
        assert!(result.is_some());
        let info = result.unwrap();
        assert!(info.starts_with('}'));
    }

    #[test]
    fn test_is_to_rf_message_not_heard() {
        let heard = vec!["W3YY".to_string()];
        let result =
            gate_is_to_rf("W2XX", "APRS", &["TCPIP*".to_string()], ":W1AW     :Hello{123", &heard);
        assert!(result.is_none());
    }

    #[test]
    fn test_is_to_rf_rejects_nogate() {
        let heard = vec!["W1AW".to_string()];
        let result = gate_is_to_rf(
            "W2XX",
            "APRS",
            &["TCPIP*".to_string(), "NOGATE".to_string()],
            ":W1AW     :Hello{123",
            &heard,
        );
        assert!(result.is_none());
    }

    #[test]
    fn test_is_to_rf_rejects_tcpxx() {
        let heard = vec!["W1AW".to_string()];
        let result =
            gate_is_to_rf("W2XX", "APRS", &["TCPXX*".to_string()], ":W1AW     :Hello{123", &heard);
        assert!(result.is_none());
    }

    #[test]
    fn test_is_to_rf_rejects_position() {
        let heard = vec!["W1AW".to_string()];
        let result =
            gate_is_to_rf("W2XX", "APRS", &["TCPIP*".to_string()], "!4200.00N/07200.00W#", &heard);
        // Non-message packets should not be gated IS→RF
        assert!(result.is_none());
    }
}
