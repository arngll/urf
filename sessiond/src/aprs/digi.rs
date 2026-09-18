// SPDX-License-Identifier: MIT

//! APRS digipeating logic.
//!
//! Supports three modes:
//! - **Standard**: Exact callsign match, set H-bit
//! - **Trace**: WIDEn-N style with call insertion
//! - **Flood**: WIDEn-N style without trace (just decrement)

use std::collections::HashMap;

use crate::types::config::AprsPathAlias;

/// Digipeater configuration.
#[derive(Debug, Clone)]
pub struct DigiConfig {
    /// Our callsign for insertion into trace paths.
    pub my_id: String,
    /// Callsigns we respond to as a standard digipeater (exact match).
    pub standard_aliases: Vec<String>,
    /// Trace-type aliases (e.g., "WIDE") with max N allowed.
    pub trace_aliases: Vec<AprsPathAlias>,
    /// Flood-type aliases (e.g., "TRACE" in some configs) with max N.
    pub flood_aliases: Vec<AprsPathAlias>,
    /// Cross-port digipeating map: source port -> list of dst ports.
    pub cross_port_map: HashMap<String, Vec<String>>,
    /// Whether to enable cross-port digi.
    pub cross_port_enabled: bool,
}

impl Default for DigiConfig {
    fn default() -> Self {
        Self {
            my_id: String::new(),
            standard_aliases: Vec::new(),
            trace_aliases: vec![AprsPathAlias { call: "WIDE".to_string(), hops: 7 }],
            flood_aliases: Vec::new(),
            cross_port_map: HashMap::new(),
            cross_port_enabled: false,
        }
    }
}

/// Result of digipeat processing.
#[derive(Debug, Clone, PartialEq)]
pub enum DigiResult {
    /// Packet should not be digipeated.
    Skip,
    /// Packet should be digipeated on the specified ports with modified path.
    Digipeat {
        /// Modified via path (the full set of digipeater addresses).
        path: Vec<DigiHop>,
        /// Ports to transmit on.
        ports: Vec<String>,
    },
}

/// A single digipeater hop in the path.
#[derive(Debug, Clone, PartialEq)]
pub struct DigiHop {
    pub call: String,
    pub has_been_repeated: bool,
}

impl DigiHop {
    pub fn new(call: &str, repeated: bool) -> Self {
        Self { call: call.to_string(), has_been_repeated: repeated }
    }
}

/// Process a packet's digipeater path for potential digipeating.
///
/// `path` is the current via path from the AX.25 frame.
/// `rx_port` is the port the packet arrived on.
///
/// Returns `DigiResult::Digipeat` with modified path and target ports, or `Skip`.
pub fn try_aprs_digi(config: &DigiConfig, path: &[DigiHop], rx_port: &str) -> DigiResult {
    if path.is_empty() {
        return DigiResult::Skip;
    }

    // Find the first un-repeated hop
    let next_hop_idx = match path.iter().position(|h| !h.has_been_repeated) {
        Some(i) => i,
        None => return DigiResult::Skip, // All hops already repeated
    };

    let hop = &path[next_hop_idx];
    let hop_upper = hop.call.to_uppercase();

    // Check standard alias (exact match)
    if config.standard_aliases.iter().any(|a| a.eq_ignore_ascii_case(&hop.call))
        || hop_upper == config.my_id.to_uppercase()
    {
        let mut new_path = path.to_vec();
        new_path[next_hop_idx].has_been_repeated = true;
        let ports = target_ports(config, rx_port);
        return DigiResult::Digipeat { path: new_path, ports };
    }

    // Check trace aliases (WIDEn-N style with call insertion)
    for AprsPathAlias { call: alias, hops: max_n } in &config.trace_aliases {
        if let Some((n, nn)) = parse_n_n(&hop_upper, alias) {
            if n > *max_n || nn == 0 || nn > n {
                return DigiResult::Skip;
            }
            let mut new_path = Vec::with_capacity(path.len() + 1);
            // Copy already-repeated hops
            new_path.extend_from_slice(&path[..next_hop_idx]);
            // Insert our callsign as repeated
            new_path.push(DigiHop::new(&config.my_id, true));
            // Decrement N
            let new_nn = nn - 1;
            if new_nn > 0 {
                new_path.push(DigiHop::new(&format!("{alias}{n}-{new_nn}"), false));
            } else {
                // Zero remaining: mark original as repeated
                new_path.push(DigiHop::new(&format!("{alias}{n}-0"), true));
            }
            // Copy remaining hops after the one we processed
            if next_hop_idx + 1 < path.len() {
                new_path.extend_from_slice(&path[next_hop_idx + 1..]);
            }
            let ports = target_ports(config, rx_port);
            return DigiResult::Digipeat { path: new_path, ports };
        }
    }

    // Check flood aliases (WIDEn-N style without trace — just decrement)
    for AprsPathAlias { call: alias, hops: max_n } in &config.flood_aliases {
        if let Some((n, nn)) = parse_n_n(&hop_upper, alias) {
            if n > *max_n || nn == 0 || nn > n {
                return DigiResult::Skip;
            }
            let mut new_path = path.to_vec();
            let new_nn = nn - 1;
            if new_nn > 0 {
                new_path[next_hop_idx] = DigiHop::new(&format!("{alias}{n}-{new_nn}"), false);
            } else {
                new_path[next_hop_idx] = DigiHop::new(&format!("{alias}{n}-0"), true);
            }
            let ports = target_ports(config, rx_port);
            return DigiResult::Digipeat { path: new_path, ports };
        }
    }

    DigiResult::Skip
}

/// Parse "ALIASn-N" format. Returns (n, N) if matched.
fn parse_n_n(hop: &str, alias: &str) -> Option<(u8, u8)> {
    let alias_upper = alias.to_uppercase();
    if !hop.starts_with(&alias_upper) {
        return None;
    }
    let rest = &hop[alias_upper.len()..];
    // rest should be "n-N" where n and N are single digits
    let parts: Vec<&str> = rest.split('-').collect();
    if parts.len() != 2 {
        return None;
    }
    let n: u8 = parts[0].parse().ok()?;
    let nn: u8 = parts[1].parse().ok()?;
    Some((n, nn))
}

fn target_ports(config: &DigiConfig, rx_port: &str) -> Vec<String> {
    if config.cross_port_enabled
        && let Some(ports) = config.cross_port_map.get(rx_port)
    {
        return ports.clone();
    }
    vec![rx_port.to_owned()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_config() -> DigiConfig {
        DigiConfig {
            my_id: "N0CALL".to_string(),
            standard_aliases: vec!["RELAY".to_string()],
            trace_aliases: vec![AprsPathAlias { call: "WIDE".to_string(), hops: 7 }],
            flood_aliases: vec![AprsPathAlias { call: "FLOOD".to_string(), hops: 3 }],
            ..Default::default()
        }
    }

    #[test]
    fn test_standard_digi() {
        let config = default_config();
        let path = vec![DigiHop::new("RELAY", false)];
        match try_aprs_digi(&config, &path, "vhf0") {
            DigiResult::Digipeat { path, ports } => {
                assert!(path[0].has_been_repeated);
                assert_eq!(ports, ["vhf0"]);
            }
            _ => panic!("Expected Digipeat"),
        }
    }

    #[test]
    fn test_standard_digi_own_call() {
        let config = default_config();
        let path = vec![DigiHop::new("N0CALL", false)];
        assert!(matches!(try_aprs_digi(&config, &path, "vhf0"), DigiResult::Digipeat { .. }));
    }

    #[test]
    fn test_trace_digi() {
        let config = default_config();
        let path = vec![DigiHop::new("WIDE2-2", false)];
        match try_aprs_digi(&config, &path, "vhf0") {
            DigiResult::Digipeat { path, ports } => {
                // Should have: N0CALL* WIDE2-1
                assert_eq!(path.len(), 2);
                assert_eq!(path[0].call, "N0CALL");
                assert!(path[0].has_been_repeated);
                assert_eq!(path[1].call, "WIDE2-1");
                assert!(!path[1].has_been_repeated);
                assert_eq!(ports, ["vhf0"]);
            }
            _ => panic!("Expected Digipeat"),
        }
    }

    #[test]
    fn test_trace_digi_last_hop() {
        let config = default_config();
        let path = vec![DigiHop::new("W1AW", true), DigiHop::new("WIDE2-1", false)];
        match try_aprs_digi(&config, &path, "vhf0") {
            DigiResult::Digipeat { path, .. } => {
                // W1AW*, N0CALL*, WIDE2-0*
                assert_eq!(path.len(), 3);
                assert_eq!(path[1].call, "N0CALL");
                assert!(path[1].has_been_repeated);
                assert_eq!(path[2].call, "WIDE2-0");
                assert!(path[2].has_been_repeated);
            }
            _ => panic!("Expected Digipeat"),
        }
    }

    #[test]
    fn test_flood_digi() {
        let config = default_config();
        let path = vec![DigiHop::new("FLOOD2-2", false)];
        match try_aprs_digi(&config, &path, "vhf0") {
            DigiResult::Digipeat { path, .. } => {
                // No call insertion, just decrement: FLOOD2-1
                assert_eq!(path.len(), 1);
                assert_eq!(path[0].call, "FLOOD2-1");
                assert!(!path[0].has_been_repeated);
            }
            _ => panic!("Expected Digipeat"),
        }
    }

    #[test]
    fn test_flood_last_hop() {
        let config = default_config();
        let path = vec![DigiHop::new("FLOOD2-1", false)];
        match try_aprs_digi(&config, &path, "vhf0") {
            DigiResult::Digipeat { path, .. } => {
                assert_eq!(path[0].call, "FLOOD2-0");
                assert!(path[0].has_been_repeated);
            }
            _ => panic!("Expected Digipeat"),
        }
    }

    #[test]
    fn test_skip_all_repeated() {
        let config = default_config();
        let path = vec![DigiHop::new("RELAY", true)];
        assert!(matches!(try_aprs_digi(&config, &path, "vhf0"), DigiResult::Skip));
    }

    #[test]
    fn test_skip_empty_path() {
        let config = default_config();
        assert!(matches!(try_aprs_digi(&config, &[], "vhf0"), DigiResult::Skip));
    }

    #[test]
    fn test_skip_unknown_alias() {
        let config = default_config();
        let path = vec![DigiHop::new("UNKNOWN", false)];
        assert!(matches!(try_aprs_digi(&config, &path, "vhf0"), DigiResult::Skip));
    }

    #[test]
    fn test_skip_excessive_n() {
        let config = default_config();
        // WIDE8-8 exceeds max_n=7
        let path = vec![DigiHop::new("WIDE8-8", false)];
        assert!(matches!(try_aprs_digi(&config, &path, "vhf0"), DigiResult::Skip));
    }

    #[test]
    fn test_cross_port() {
        let mut config = default_config();
        config.cross_port_enabled = true;
        config.cross_port_map.insert(
            "vhf0".to_owned(),
            vec!["vhf0".to_owned(), "vhf1".to_owned(), "udp0".to_owned()],
        );
        let path = vec![DigiHop::new("RELAY", false)];
        match try_aprs_digi(&config, &path, "vhf0") {
            DigiResult::Digipeat { ports, .. } => {
                assert_eq!(ports, ["vhf0", "vhf1", "udp0"]);
            }
            _ => panic!("Expected Digipeat"),
        }
    }

    #[test]
    fn test_parse_n_n() {
        assert_eq!(parse_n_n("WIDE2-1", "WIDE"), Some((2, 1)));
        assert_eq!(parse_n_n("WIDE7-7", "WIDE"), Some((7, 7)));
        assert_eq!(parse_n_n("FLOOD3-2", "FLOOD"), Some((3, 2)));
        assert_eq!(parse_n_n("RELAY", "WIDE"), None);
        assert_eq!(parse_n_n("WIDE", "WIDE"), None);
    }
}
