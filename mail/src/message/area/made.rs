// SPDX-License-Identifier: ISC

use std::fmt;

use super::{Area, SENT};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0} cannot be the name of an area that a user makes")]
pub struct NotMakeable(pub Area);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MadeArea(Area);

impl MadeArea {
    pub fn with_those_above(&self) -> impl Iterator<Item = Self> {
        let Area { top, under } = &self.0;
        (1..=under.len())
            .map(|depth| Self(Area { top: top.clone(), under: under[..depth].to_vec() }))
    }
}

fn may_be_made(level: &str) -> bool {
    let in_a_name = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    level.starts_with(|c: char| c.is_ascii_alphabetic())
        && level.chars().all(in_a_name)
        && level != SENT
}

impl TryFrom<Area> for MadeArea {
    type Error = NotMakeable;

    fn try_from(area: Area) -> Result<Self, NotMakeable> {
        let is_under_a_user = area.owner().is_some() && area.user().is_some();
        if is_under_a_user && area.levels().skip(1).all(may_be_made) {
            Ok(Self(area))
        } else {
            Err(NotMakeable(area))
        }
    }
}

impl AsRef<Area> for MadeArea {
    fn as_ref(&self) -> &Area {
        &self.0
    }
}

impl From<MadeArea> for Area {
    fn from(MadeArea(area): MadeArea) -> Self {
        area
    }
}

impl fmt::Display for MadeArea {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}
