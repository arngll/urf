//! AX.25 digipeater relay logic.
//!
//! A pure function that inspects a frame's digipeater path and returns a
//! modified frame if the next hop matches one of our station identities.
//! The caller decides where to transmit the result.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use crate::ax25::frame::Frame;
use crate::station;

/// Mark the next digipeater hop if it matches one of our station IDs.
///
/// Sets the H bit on the first unrepeated entry that matches `our_ids`.
/// Returns the matched station ID if the H bit was set, or `None` if
/// no match (the frame should not be retransmitted by us).
pub fn digipeat(frame: &mut Frame, our_ids: &[station::Id]) -> Option<station::Id> {
    let next_hop = match frame.digipeaters.iter().position(|d| !d.c_or_h) {
        Some(i) => i,
        None => return None,
    };
    let id = frame.digipeaters[next_hop].id;
    if !our_ids.contains(&id) {
        return None;
    }
    frame.digipeaters[next_hop].c_or_h = true;
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ax25::frame::{ControlField, Pid, Poll, PollFinal, UnnumberedKind};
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
                poll_final: PollFinal::Poll(Poll::NoPoll),
            },
            pid: Some(Pid::NoLayer3),
            info: Bytes::new(),
        }
    }
    fn id(s: &str) -> Id {
        Id::try_from(s).unwrap()
    }

    // Scenario 1: single digi, H=0, matches our ID → H bit flipped.
    #[test]
    fn single_digi_match() {
        let mut frame = ui_frame(vec![wire("VK3XX-1", false)]);
        let dst = frame.dst;
        let src = frame.src;
        let control = frame.control.clone();
        let our_ids = [id("VK3XX-1")];
        assert!(digipeat(&mut frame, &our_ids).is_some());
        assert!(frame.digipeaters[0].c_or_h, "H bit must be set");
        // Rest of frame unchanged.
        assert_eq!(frame.dst, dst);
        assert_eq!(frame.src, src);
        assert_eq!(frame.control, control);
    }

    // Scenario 2: single digi, H=0, does NOT match → false, frame unchanged.
    #[test]
    fn single_digi_no_match() {
        let mut frame = ui_frame(vec![wire("OTHER", false)]);
        let our_ids = [id("VK3XX-1")];
        assert!(digipeat(&mut frame, &our_ids).is_none());
        assert!(!frame.digipeaters[0].c_or_h, "H bit must stay clear");
    }

    // Scenario 3: alias match (RELAY).
    #[test]
    fn alias_match() {
        let mut frame = ui_frame(vec![wire("RELAY", false)]);
        let our_ids = [id("RELAY")];
        assert!(digipeat(&mut frame, &our_ids).is_some());
        assert!(frame.digipeaters[0].c_or_h);
    }

    // Scenario 4: two digis, first already done (H=1), second matches → digipeated.
    #[test]
    fn second_digi_after_done_first() {
        let mut frame = ui_frame(vec![wire("A", true), wire("B", false)]);
        let our_ids = [id("B")];
        assert!(digipeat(&mut frame, &our_ids).is_some());
        assert!(frame.digipeaters[0].c_or_h, "first H stays set");
        assert!(frame.digipeaters[1].c_or_h, "second H must be set");
    }

    // Scenario 5: two digis, first NOT done (H=0), second matches us → false.
    // We are not the next hop; A must relay first.
    #[test]
    fn skip_when_prior_not_done() {
        let mut frame = ui_frame(vec![wire("A", false), wire("B", false)]);
        let our_ids = [id("B")];
        assert!(digipeat(&mut frame, &our_ids).is_none());
    }

    // Scenario 6: no digipeaters → false.
    #[test]
    fn no_digipeaters() {
        let mut frame = ui_frame(vec![]);
        let our_ids = [id("VK3XX-1")];
        assert!(digipeat(&mut frame, &our_ids).is_none());
    }

    // Scenario 7: all H=1 (fully digipeated) → false.
    #[test]
    fn fully_digipeated() {
        let mut frame = ui_frame(vec![wire("A", true), wire("B", true)]);
        let our_ids = [id("A"), id("B")];
        assert!(digipeat(&mut frame, &our_ids).is_none());
    }
}
