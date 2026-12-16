// SPDX-License-Identifier: ISC

use std::cmp::Reverse;

use urf::types::netrom::Alias;

pub(super) const ALIASES_PER_DESTINATION: usize = 16;

const REFRESHES: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Heard {
    Nodes { obsolescence: u8 },
    Rif,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Known {
    alias: Alias,
    broadcasts: u8,
    refreshes: u8,
}

impl Known {
    fn new(alias: Alias, heard: Heard) -> Self {
        let mut known = Self { alias, broadcasts: 0, refreshes: 0 };
        known.refresh(heard);
        known
    }

    fn refresh(&mut self, heard: Heard) {
        match heard {
            Heard::Nodes { obsolescence } => self.broadcasts = obsolescence,
            Heard::Rif => self.refreshes = REFRESHES,
        }
    }

    fn left(&self) -> (u8, u8) {
        (self.broadcasts, self.refreshes)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Aliases(Vec<Known>);

impl Aliases {
    pub(super) fn iter(&self) -> impl Iterator<Item = Alias> + '_ {
        self.0.iter().map(|known| known.alias)
    }

    pub(super) fn or_blank(&self) -> impl Iterator<Item = Alias> + '_ {
        self.iter().chain(self.is_empty().then_some(Alias::BLANK))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn hear(&mut self, alias: Alias, heard: Heard) -> bool {
        if alias.is_blank() {
            return false;
        }
        let known = self.0.iter_mut().find(|known| known.alias == alias);
        let new = known.is_none();
        match known {
            Some(known) => known.refresh(heard),
            None => self.0.push(Known::new(alias, heard)),
        }
        self.settle();
        self.0.truncate(ALIASES_PER_DESTINATION);
        new && self.iter().any(|kept| kept == alias)
    }

    pub(super) fn age(&mut self) {
        for known in &mut self.0 {
            known.broadcasts = known.broadcasts.saturating_sub(1);
        }
        self.settle();
    }

    pub(super) fn age_inp3(&mut self) {
        for known in &mut self.0 {
            known.refreshes = known.refreshes.saturating_sub(1);
        }
        self.settle();
    }

    fn settle(&mut self) {
        self.0.sort_by_key(|known| Reverse(known.left()));
        let live = self.0.iter().take_while(|known| known.left() != (0, 0)).count();
        self.0.truncate(live.max(1));
    }
}
