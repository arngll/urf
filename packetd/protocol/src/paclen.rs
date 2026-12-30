// SPDX-License-Identifier: ISC

use std::num::NonZeroU16;

const LEAST: NonZeroU16 = NonZeroU16::new(64).unwrap();

const STEP: f64 = 32.0;

const HORIZON: f64 = 8192.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    floor: NonZeroU16,
    ceiling: NonZeroU16,
}

impl Range {
    pub fn new(floor: NonZeroU16, ceiling: NonZeroU16) -> Option<Self> {
        (floor <= ceiling).then_some(Self { floor, ceiling })
    }

    pub fn up_to(ceiling: NonZeroU16) -> Self {
        Self { floor: LEAST.min(ceiling), ceiling }
    }

    pub fn floor(self) -> NonZeroU16 {
        self.floor
    }

    pub fn ceiling(self) -> NonZeroU16 {
        self.ceiling
    }

    #[must_use]
    pub fn held_to(self, most: NonZeroU16) -> Self {
        Self { floor: self.floor.min(most), ceiling: self.ceiling.min(most) }
    }
}

impl From<NonZeroU16> for Range {
    fn from(size: NonZeroU16) -> Self {
        Self { floor: size, ceiling: size }
    }
}

impl std::fmt::Display for Range {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { floor, ceiling } = self;
        if floor == ceiling { write!(f, "{ceiling}") } else { write!(f, "{floor} to {ceiling}") }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    pub frames: usize,
    pub data: usize,
    pub lost: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Counts {
    octets: f64,
    lost: f64,
}

impl Counts {
    pub fn sent(&mut self, octets: usize) {
        self.octets += octets as f64;
        while self.octets > HORIZON {
            self.octets /= 2.0;
            self.lost /= 2.0;
        }
    }

    pub fn lost(&mut self, frames: usize) {
        self.lost += frames as f64;
    }

    pub fn add(&mut self, tally: Tally, overhead: usize) {
        self.lost(tally.lost);
        self.sent(tally.data + tally.frames * overhead);
    }

    pub fn loss(self) -> Option<f64> {
        if self.octets > 0.0 { Some(self.lost / self.octets) } else { None }
    }
}

pub fn effective(loss: f64, overhead: usize, range: Range) -> NonZeroU16 {
    let overhead = overhead as f64;
    let decay = -(-loss).ln_1p();
    let best = overhead / 2.0 * ((1.0 + 4.0 / (overhead * decay)).sqrt() - 1.0);
    let stepped = (best / STEP).floor() * STEP;
    NonZeroU16::new(stepped as u16)
        .map_or(range.floor, |size| size.clamp(range.floor, range.ceiling))
}

#[cfg(test)]
mod tests;
