// SPDX-License-Identifier: ISC

use super::Key;

pub fn key() -> Key {
    Key::from([0xAA; 32])
}
