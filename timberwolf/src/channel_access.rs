// SPDX-License-Identifier: ISC

//! Channel access: when a channel's transmitter may key.
//!
//! KISS section 6 p-persistent CSMA, decided once a slot from carrier
//! detect and a random draw.  A full-duplex channel keys without
//! looking at the channel.
//! Design: [channel-access](/docs/timberwolf/design/channel-access.md)

use std::time::Duration;

/// KISS P: a draw from 0 to 255 at or below it keys the transmitter,
/// so p = (P + 1) / 256.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Persistence(pub u8);

/// Whether the channel shares one frequency for sending and receiving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Duplex {
    Half,
    Full,
}

/// How a channel contends for the air: KISS P, SlotTime and
/// FullDuplex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    pub persistence: Persistence,
    pub slot_time: Duration,
    pub duplex: Duplex,
}

impl Default for Access {
    fn default() -> Self {
        Self {
            persistence: Persistence(63),
            slot_time: Duration::from_millis(100),
            duplex: Duplex::Half,
        }
    }
}

/// What a station with frames queued does at a slot boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Key,
    Defer,
}

/// KISS section 6: key when the channel is clear and the draw is at or
/// below P; otherwise wait a slot and sense again.
pub fn contend(dcd: bool, draw: u8, persistence: Persistence) -> Slot {
    if !dcd && draw <= persistence.0 {
        Slot::Key
    } else {
        Slot::Defer
    }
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
                slot_time: Duration::from_millis(100),
                duplex: Duplex::Half,
            }
        );
    }
}
