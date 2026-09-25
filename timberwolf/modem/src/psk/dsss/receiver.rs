// SPDX-License-Identifier: MIT

use super::despread_soft;

#[derive(Clone, Copy, Default)]
enum Acquisition {
    #[default]
    Searching,
    Zero,
    Preamble,
    Delimiter,
}

impl Acquisition {
    fn push(&mut self, nibble: u8) -> bool {
        let acquired = matches!((*self, nibble), (Self::Delimiter, 0xa));
        *self = match (*self, nibble) {
            (Self::Searching, 0) => Self::Zero,
            (Self::Zero | Self::Preamble, 0) => Self::Preamble,
            (Self::Preamble, 7) => Self::Delimiter,
            (_, 0) => Self::Zero,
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
        let (nibble, _) = despread_soft(&self.chips);
        if self.locked.is_some() {
            return match self.low.take() {
                Some(low) => Some(Event::Byte(low | nibble << 4)),
                None => {
                    self.low = Some(nibble);
                    None
                }
            };
        }
        if self.acquisition[self.phase].push(nibble) {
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
