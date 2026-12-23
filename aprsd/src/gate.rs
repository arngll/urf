// SPDX-License-Identifier: ISC

//! Rules for gating packets from RF to APRS-IS.
//!
//! Every packet is gated except third-party traffic, queries, telemetry
//! definitions, and packets with TCPIP, TCPXX, NOGATE or RFONLY in the path.

use crate::config::AprsConfig;
use urf::types::aprs::{Hop, Path, Tnc2};

const TELEMETRY_DEFINITIONS: [&[u8]; 4] = [b":PARM.", b":UNIT.", b":EQNS.", b":BITS."];

pub(crate) fn names_any(path: &Path, words: &[&str]) -> bool {
    path.0.iter().any(|hop| words.iter().any(|word| hop.call.eq_ignore_ascii_case(word)))
}

fn defines_telemetry(info: &[u8]) -> bool {
    let upper = info.to_ascii_uppercase();
    TELEMETRY_DEFINITIONS.iter().any(|name| upper.windows(name.len()).any(|at| at == *name))
}

/// Prepare a packet heard on RF for sending to APRS-IS.
///
/// Returns the packet with the q construct and our ID added to its path,
/// or `None` if it should not be gated.
pub fn gate_rf_to_is(heard: Tnc2, config: &AprsConfig) -> Option<Tnc2> {
    if names_any(&heard.path, &["TCPIP", "TCPXX", "NOGATE", "RFONLY"]) {
        return None;
    }

    // Don't gate third-party traffic, which already came from APRS-IS.
    if heard.info.starts_with(b"}") {
        return None;
    }

    // Don't gate queries
    if heard.info.starts_with(b"?") {
        return None;
    }

    // Don't gate telemetry definitions (parameter names, units, etc.)
    if heard.info.starts_with(b":") && defines_telemetry(&heard.info) {
        return None;
    }

    // Append the q construct and our ID to the path.
    let mut gated = heard;
    let construct = if config.rx_only { "qAO" } else { "qAR" };
    let q =
        [construct, config.id.as_str()].map(|call| Hop { call: call.to_owned(), repeated: false });
    gated.path.0.extend(q);
    Some(gated)
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::*;

    fn igate(rx_only: bool) -> AprsConfig {
        AprsConfig { id: "N0CALL".to_owned(), rx_only, ..AprsConfig::default() }
    }

    fn heard(path: &[&str], info: &'static [u8]) -> Tnc2 {
        let path = path.iter().map(|call| Hop { call: (*call).to_owned(), repeated: false });
        Tnc2 {
            src: "W1AW-5".to_owned(),
            dst: "APRS".to_owned(),
            path: Path(path.collect()),
            info: Bytes::from_static(info),
        }
    }

    #[test]
    fn test_rf_to_is_normal() {
        let result = gate_rf_to_is(heard(&["WIDE1-1"], b"!4200.00N/07200.00W#"), &igate(false));
        assert_eq!(
            result.map(|line| line.to_bytes()).as_deref(),
            Some(&b"W1AW-5>APRS,WIDE1-1,qAR,N0CALL:!4200.00N/07200.00W#"[..])
        );
    }

    #[test]
    fn a_receive_only_igate_gates_with_qao() {
        assert_eq!(
            gate_rf_to_is(heard(&["WIDE1-1"], b">status"), &igate(true))
                .map(|line| line.to_bytes()),
            Some(Bytes::from_static(b"W1AW-5>APRS,WIDE1-1,qAO,N0CALL:>status"))
        );
    }

    fn is_kept_off_is(hop: &str) -> bool {
        gate_rf_to_is(heard(&["WIDE1-1", hop], b">status"), &igate(false)).is_none()
    }

    #[test]
    fn a_packet_with_tcpip_tcpxx_nogate_or_rfonly_in_its_path_is_not_gated() {
        assert_eq!(
            ["TCPIP", "TCPXX", "NOGATE", "RFONLY", "nogate", "WIDE2-1"].map(is_kept_off_is),
            [true, true, true, true, true, false]
        );
    }

    #[test]
    fn test_rf_to_is_rejects_third_party() {
        let result = gate_rf_to_is(heard(&[], b"}W2XX>APRS:>status"), &igate(false));
        assert!(result.is_none());
    }

    #[test]
    fn test_rf_to_is_rejects_query() {
        let result = gate_rf_to_is(heard(&[], b"?APRS?"), &igate(false));
        assert!(result.is_none());
    }

    #[test]
    fn a_definition_of_telemetry_is_not_gated_whatever_its_case_and_octets() {
        let gated = |info: &'static [u8]| gate_rf_to_is(heard(&[], info), &igate(false)).is_some();
        assert_eq!(
            [
                gated(b":W1AW-5   :PARM.Volts,\xE9"),
                gated(b":W1AW-5   :unit.V"),
                gated(b":W1AW-5   :EQNS.0,1,0"),
                gated(b":W1AW-5   :BITS.1"),
                gated(b":W1AW-5   :caf\xE9"),
            ],
            [false, false, false, false, true]
        );
    }
}
