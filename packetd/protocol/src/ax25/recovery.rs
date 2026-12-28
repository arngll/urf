// SPDX-License-Identifier: ISC

use super::state::{Mod8Window, RejectMode, WindowSize};
use crate::seq::Window;
use urf_protocol::ax25::Modulus;

const HALF_OF_8: Mod8Window = Window::new(4).expect("four is a window at modulo 8");
const HALF_OF_128: Window<127> = Window::new(64).expect("sixty-four is a window at modulo 128");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Recovery {
    /// Reject recovery mode.
    reject_mode: RejectMode,
    /// k: maximum outstanding I-frames, and the modulus they are counted under.
    window_size: WindowSize,
}

impl Recovery {
    pub(crate) fn new(reject_mode: RejectMode, window_size: WindowSize) -> Self {
        let window_size = match (reject_mode, window_size) {
            (RejectMode::Rej, any) => any,
            (RejectMode::Srej | RejectMode::SrejMultiframe, WindowSize::Mod8(window)) => {
                WindowSize::Mod8(window.min(HALF_OF_8))
            }
            (RejectMode::Srej | RejectMode::SrejMultiframe, WindowSize::Mod128(window)) => {
                WindowSize::Mod128(window.min(HALF_OF_128))
            }
        };
        Self { reject_mode, window_size }
    }

    pub(crate) fn reject_mode(self) -> RejectMode {
        self.reject_mode
    }

    pub(crate) fn window_size(self) -> WindowSize {
        self.window_size
    }

    pub(crate) fn modulus(self) -> Modulus {
        self.window_size.modulus()
    }

    #[must_use]
    pub(crate) fn at(self, modulus: Modulus) -> Self {
        Self::new(self.reject_mode, self.window_size.at(modulus))
    }
}
