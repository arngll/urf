// SPDX-License-Identifier: ISC

use super::despread_soft;

const PREAMBLE_SYMBOLS: usize = 4;

const AGREEING_ABOVE: f32 = 0.5;

#[derive(Clone, Copy)]
struct Agreement {
    score: f32,
    magnitude: f32,
}

impl Agreement {
    fn and(self, other: Self) -> Self {
        Self { score: self.score + other.score, magnitude: self.magnitude + other.magnitude }
    }

    fn agrees(self) -> bool {
        self.score > AGREEING_ABOVE * self.magnitude
    }
}

#[derive(Clone, Copy, Default)]
enum Acquisition {
    #[default]
    Searching,
    Preamble {
        zeros: usize,
        heard: Agreement,
    },
    Delimiter {
        heard: Agreement,
    },
}

impl Acquisition {
    fn delimiting(zeros: usize, heard: Agreement) -> Self {
        if zeros >= PREAMBLE_SYMBOLS { Self::Delimiter { heard } } else { Self::Searching }
    }

    fn push(&mut self, nibble: u8, agreement: Agreement) -> bool {
        let acquired = matches!(
            (*self, nibble),
            (Self::Delimiter { heard }, 0xa) if heard.and(agreement).agrees()
        );
        *self = match (*self, nibble) {
            (Self::Preamble { zeros, heard }, 0) => {
                Self::Preamble { zeros: zeros + 1, heard: heard.and(agreement) }
            }
            (Self::Preamble { zeros, heard }, 7) => Self::delimiting(zeros, heard.and(agreement)),
            (_, 0) => Self::Preamble { zeros: 1, heard: agreement },
            _ => Self::Searching,
        };
        acquired
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Start,
    Byte(u8),
}

#[derive(Default)]
pub struct Receiver {
    chips: [f32; 32],
    filled: usize,
    phase: usize,
    acquisition: [Acquisition; 32],
    locked: Option<usize>,
    low: Option<u8>,
}

impl Receiver {
    pub fn push(&mut self, chip: f32) -> Option<Event> {
        self.chips.rotate_left(1);
        self.chips[31] = chip;
        self.phase = (self.phase + 1) % 32;
        self.filled = (self.filled + 1).min(32);
        if self.filled < 32 || self.locked.is_some_and(|phase| phase != self.phase) {
            return None;
        }
        let (nibble, score) = despread_soft(&self.chips);
        if self.locked.is_some() {
            let Some(low) = self.low.take() else {
                self.low = Some(nibble);
                return None;
            };
            return Some(Event::Byte(low | nibble << 4));
        }
        let magnitude = self.chips.iter().map(|chip| chip.abs()).sum();
        if self.acquisition[self.phase].push(nibble, Agreement { score, magnitude }) {
            self.locked = Some(self.phase);
            self.low = None;
            return Some(Event::Start);
        }
        None
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests;
