//! AX.25 digipeater relay logic.
//!
//! A pure function that inspects a frame's digipeater path and returns a
//! modified frame if the next hop matches one of our station identities.
//! The caller decides where to transmit the result.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use crate::ax25::frame::Frame;
use crate::station;

/// Inspect the frame's digipeater path and return a modified frame if the
/// next unrepeated hop matches one of our station IDs.
///
/// Returns `Some(modified_frame)` when:
/// - All preceding digipeater entries have H=1 (already relayed).
/// - The first entry with H=0 matches one of `our_ids`.
/// - The H bit on that entry is set to 1 in the returned frame.
///
/// Returns `None` if no digipeating is needed (no match, no digipeaters,
/// or the path is fully consumed).
pub fn digipeat(frame: &Frame, our_ids: &[station::Id]) -> Option<Frame> {
    let next_hop = frame.digipeaters.iter().position(|d| !d.c_or_h)?;
    if !our_ids.contains(&frame.digipeaters[next_hop].id) {
        return None;
    }
    let mut result = frame.clone();
    result.digipeaters[next_hop].c_or_h = true;
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ax25::frame::{ControlField, Pid, UnnumberedKind};
    use crate::station::{Id, WireId};
    use bytes::Bytes;

    fn wire(s: &str, c_or_h: bool) -> WireId {
        WireId::new(Id::try_from(s).unwrap(), c_or_h)
    }

    fn ui_frame(digipeaters: Vec<WireId>) -> Frame {
        Frame {
            dst: wire("NJ7P", true),
            src: wire("N7LEM", false),
            digipeaters,
            control: ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: false,
            },
            pid: Some(Pid::NoLayer3),
            info: Bytes::new(),
        }
    }
    fn id(s: &str) -> Id {
        Id::try_from(s).unwrap()
    }

    // Scenario 1: single digi, H=0, matches our ID → digipeated.
    #[test]
    fn single_digi_match() {
        let frame = ui_frame(vec![wire("VK3XX-1", false)]);
        let our_ids = [id("VK3XX-1")];
        let result = digipeat(&frame, &our_ids).unwrap();
        assert!(result.digipeaters[0].c_or_h, "H bit must be set");
        // Rest of frame unchanged.
        assert_eq!(result.dst, frame.dst);
        assert_eq!(result.src, frame.src);
        assert_eq!(result.control, frame.control);
        assert_eq!(result.pid, frame.pid);
        assert_eq!(result.info, frame.info);
        // Original frame not mutated.
        assert!(!frame.digipeaters[0].c_or_h);
    }

    // Scenario 2: single digi, H=0, does NOT match → None.
    #[test]
    fn single_digi_no_match() {
        let frame = ui_frame(vec![wire("OTHER", false)]);
        let our_ids = [id("VK3XX-1")];
        assert!(digipeat(&frame, &our_ids).is_none());
    }

    // Scenario 3: alias match (RELAY).
    #[test]
    fn alias_match() {
        let frame = ui_frame(vec![wire("RELAY", false)]);
        let our_ids = [id("RELAY")];
        let result = digipeat(&frame, &our_ids).unwrap();
        assert!(result.digipeaters[0].c_or_h);
    }

    // Scenario 4: two digis, first already done (H=1), second matches → digipeated.
    #[test]
    fn second_digi_after_done_first() {
        let frame = ui_frame(vec![wire("A", true), wire("B", false)]);
        let our_ids = [id("B")];
        let result = digipeat(&frame, &our_ids).unwrap();
        assert!(result.digipeaters[0].c_or_h, "first H stays set");
        assert!(result.digipeaters[1].c_or_h, "second H must be set");
    }

    // Scenario 5: two digis, first NOT done (H=0), second matches us → None.
    // We are not the next hop; A must relay first.
    #[test]
    fn skip_when_prior_not_done() {
        let frame = ui_frame(vec![wire("A", false), wire("B", false)]);
        let our_ids = [id("B")];
        assert!(digipeat(&frame, &our_ids).is_none());
    }

    // Scenario 6: no digipeaters → None.
    #[test]
    fn no_digipeaters() {
        let frame = ui_frame(vec![]);
        let our_ids = [id("VK3XX-1")];
        assert!(digipeat(&frame, &our_ids).is_none());
    }

    // Scenario 7: all H=1 (fully digipeated) → None.
    #[test]
    fn fully_digipeated() {
        let frame = ui_frame(vec![wire("A", true), wire("B", true)]);
        let our_ids = [id("A"), id("B")];
        assert!(digipeat(&frame, &our_ids).is_none());
    }
}
