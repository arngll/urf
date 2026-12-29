// SPDX-License-Identifier: ISC

//! Channel access: decides when a channel's transmitter may key.
//!
//! This is the p-persistent CSMA of KISS section 6.  The decision is made
//! once per slot from carrier detect and a random draw.  A full-duplex
//! channel keys without checking for a carrier.
//!
//! Design: [channel-access](/docs/timberwolf/design/channel-access.md)

use std::time::Duration;

/// The KISS P parameter.  The transmitter keys when a random draw from 0 to
/// 255 is at or below it, so p = (P + 1) / 256.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Persistence(pub u8);

impl Persistence {
    pub const ALWAYS: Self = Self(u8::MAX);
}

/// Whether the channel shares one frequency for sending and receiving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Duplex {
    Half,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotTime(Duration);

impl SlotTime {
    const SHORTEST: Duration = Duration::from_millis(10);
    const LONGEST: Duration = Duration::from_millis(2550);

    pub fn new(duration: Duration) -> Option<Self> {
        (Self::SHORTEST..=Self::LONGEST).contains(&duration).then_some(Self(duration))
    }

    pub fn duration(self) -> Duration {
        self.0
    }
}

impl Default for SlotTime {
    fn default() -> Self {
        Self(Duration::from_millis(100))
    }
}

/// The parameters for channel access: KISS P, SlotTime and FullDuplex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    pub persistence: Persistence,
    pub slot_time: SlotTime,
    pub duplex: Duplex,
}

impl Default for Access {
    fn default() -> Self {
        Self { persistence: Persistence(63), slot_time: SlotTime::default(), duplex: Duplex::Half }
    }
}

/// What a station with queued frames does at a slot boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Key,
    Defer,
}

/// Decides whether to key at a slot boundary, as in KISS section 6.  The
/// station keys if the channel is clear and the draw is at or below P.
/// Otherwise it waits for a slot and checks again.
pub fn contend(dcd: bool, draw: u8, persistence: Persistence) -> Slot {
    if !dcd && draw <= persistence.0 { Slot::Key } else { Slot::Defer }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clear_channel_keys_on_a_draw_at_or_below_p() {
        assert_eq!(contend(false, 63, Persistence(63)), Slot::Key);
        assert_eq!(contend(false, 0, Persistence(0)), Slot::Key);
        assert_eq!(contend(false, 255, Persistence(255)), Slot::Key);
    }

    #[test]
    fn a_clear_channel_defers_on_a_draw_above_p() {
        assert_eq!(contend(false, 64, Persistence(63)), Slot::Defer);
        assert_eq!(contend(false, 1, Persistence(0)), Slot::Defer);
    }

    #[test]
    fn a_busy_channel_defers_whatever_the_draw() {
        assert_eq!(contend(true, 0, Persistence(255)), Slot::Defer);
    }

    #[test]
    fn a_channel_that_says_nothing_contends_as_kiss_and_dire_wolf_do() {
        assert_eq!(
            Access::default(),
            Access {
                persistence: Persistence(63),
                slot_time: SlotTime::new(Duration::from_millis(100)).unwrap(),
                duplex: Duplex::Half,
            }
        );
    }

    #[test]
    fn a_slot_is_one_to_255_of_kiss_s_10_ms_units() {
        let slot = |ms| SlotTime::new(Duration::from_millis(ms)).map(SlotTime::duration);
        assert_eq!(slot(10), Some(Duration::from_millis(10)));
        assert_eq!(slot(2550), Some(Duration::from_millis(2550)));
        assert_eq!(slot(0), None);
        assert_eq!(slot(9), None);
        assert_eq!(slot(2551), None);
    }
}
