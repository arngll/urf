// SPDX-License-Identifier: ISC

//! What a channel does to the frames on it, decided for each frame by
//! the run's seed: the air of the `ether` modem, and of the simulation
//! (docs/packetd/design/simulation.md).  Every decision is a pure function of
//! the seed, the channel, the frame's number and what is being
//! decided, so a run repeats exactly and each decision about a frame is
//! its own.

use std::time::Duration;

/// What a channel does to the frames on it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Impairments {
    /// The share of frames lost.
    pub loss: f64,
    /// The share of frames delivered twice.
    pub duplicate: f64,
    /// What every frame waits.
    pub delay: Duration,
    /// The most a frame waits on top of that; each frame, and each
    /// copy, draws its own share, so frames overtake one another.
    pub jitter: Duration,
}

impl Impairments {
    /// Whether the `nth` frame on `channel` is lost.
    pub fn lost(&self, seed: u64, channel: u64, nth: u64) -> bool {
        self.loss > 0.0 && draw(seed, channel, nth, LOSS) < self.loss
    }

    /// How many times the `nth` frame on `channel` is delivered: once,
    /// or twice.
    pub fn copies(&self, seed: u64, channel: u64, nth: u64) -> u64 {
        if self.duplicate > 0.0 && draw(seed, channel, nth, DUPLICATE) < self.duplicate {
            2
        } else {
            1
        }
    }

    /// How long the `copy`th delivery of the `nth` frame on `channel`
    /// waits.
    pub fn wait(&self, seed: u64, channel: u64, nth: u64, copy: u64) -> Duration {
        self.delay + self.jitter.mul_f64(draw(seed, channel, nth, JITTER + copy))
    }
}

/// The draws a frame is subject to; a copy's jitter is `JITTER` plus
/// its number, so the copies wait differently.
const LOSS: u64 = 0;
const DUPLICATE: u64 = 1;
const JITTER: u64 = 2;

/// A number in `[0, 1)` for the `nth` event on a channel and a
/// `draw`: SplitMix64 over the seed, the channel, the event's number
/// and the draw, so the same run makes the same decisions and each
/// decision is its own.
pub fn draw(seed: u64, channel: u64, nth: u64, draw: u64) -> f64 {
    let mut z = seed
        .wrapping_add(channel.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add(nth.wrapping_mul(0xBF58_476D_1CE4_E5B9))
        .wrapping_add(draw.wrapping_mul(0x94D0_49BB_1331_11EB))
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 53) as f64
}

#[cfg(test)]
mod tests;
