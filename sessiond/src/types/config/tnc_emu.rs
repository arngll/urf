// SPDX-License-Identifier: MIT

use std::fmt;
use std::path::PathBuf;

use crate::types::station;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortConfig {
    pub enabled: bool,
    pub pty_path: PathBuf,
    pub streams: Streams,
    pub id: station::Id,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Streams(u8);

impl Streams {
    pub const MAX: u8 = 26;

    pub fn new(count: u8) -> Option<Self> {
        (1..=Self::MAX).contains(&count).then_some(Self(count))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

impl Default for Streams {
    fn default() -> Self {
        Self(1)
    }
}

impl fmt::Display for Streams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tnc_offers_one_to_twenty_six_streams() {
        assert_eq!(Streams::new(0), None);
        assert_eq!(Streams::new(1).map(Streams::get), Some(1));
        assert_eq!(Streams::new(26).map(Streams::get), Some(26));
        assert_eq!(Streams::new(27), None);
        assert_eq!(Streams::default().get(), 1);
    }
}
