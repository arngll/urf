// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;

use messagesd_client::Error;
use messagesd_client::message::Requester;
use urf::station;
use urf_mail::message::Area;

const INBOX: &str = "INBOX";

const USERS_UIDS: NonZeroU32 = NonZeroU32::MIN;

const BULLETIN_UIDS: NonZeroU32 = USERS_UIDS.saturating_add(1);

pub(crate) struct Mailboxes {
    user: station::Callsign,
    areas: Vec<Area>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotCreatable {
    Exists,
    UnderAnother,
    Unnameable,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Name {
    pub text: String,
    pub selectable: bool,
}

impl Mailboxes {
    pub(crate) async fn of(
        messages: &messagesd_client::message::Handle,
        user: &station::Callsign,
    ) -> Result<Self, Error> {
        let made = messages.made_areas(user, Requester::User(*user)).await?;
        let categories = messages.categories(None).await?;
        let bulletin_areas =
            categories.iter().filter_map(|category| Area::addressed_to(&category.name));
        Ok(Self::new(*user, made.into_iter().map(|made| made.area), bulletin_areas))
    }

    fn new(
        user: station::Callsign,
        made: impl IntoIterator<Item = Area>,
        bulletin_areas: impl IntoIterator<Item = Area>,
    ) -> Self {
        let bulletin_areas = bulletin_areas.into_iter().filter(|area| !area.is_of(&user));
        let areas = [Area::of_user(&user), Area::sent_by(&user)]
            .into_iter()
            .chain(made)
            .chain(bulletin_areas)
            .collect();
        let mut mailboxes = Self { user, areas };
        let named: Vec<Area> =
            mailboxes.areas.iter().filter(|area| mailboxes.is_named(area)).cloned().collect();
        mailboxes.areas = named;
        mailboxes
    }

    fn is_named(&self, area: &Area) -> bool {
        self.find(&name_of(area, &self.user)) == Some(area)
    }

    pub(crate) fn find(&self, name: &str) -> Option<&Area> {
        let own = own_area(name, &self.user)?;
        let from_the_root = path(name)?;
        [own, from_the_root]
            .iter()
            .find_map(|wanted| self.areas.iter().find(|area| *area == wanted))
    }

    pub(crate) fn creatable(&self, name: &str) -> Result<Area, NotCreatable> {
        let area = own_area(name, &self.user).ok_or(NotCreatable::Unnameable)?;
        if self.find(&name_of(&area, &self.user)).is_some() {
            return Err(NotCreatable::Exists);
        }
        let mut above = std::iter::successors(area.above(), Area::above);
        if above.any(|above| self.is_name_of_another(&above)) {
            return Err(NotCreatable::UnderAnother);
        }
        Ok(area)
    }

    fn is_name_of_another(&self, area: &Area) -> bool {
        self.find(&name_of(area, &self.user)).is_some_and(|found| found != area)
    }

    pub(crate) fn matching(&self, pattern: &str) -> Vec<Name> {
        if pattern.is_empty() {
            return vec![Name { text: String::new(), selectable: false }];
        }
        self.areas
            .iter()
            .map(|area| name_of(area, &self.user))
            .filter(|text| matches(pattern, text))
            .map(|text| Name { text, selectable: true })
            .collect()
    }
}

pub(crate) fn uid_validity(area: &Area, user: &station::Callsign) -> NonZeroU32 {
    if area.is_of(user) { USERS_UIDS } else { BULLETIN_UIDS }
}

fn name_of(area: &Area, user: &station::Callsign) -> String {
    if *area == Area::of_user(user) {
        return INBOX.to_owned();
    }
    let above_the_name = usize::from(area.is_of(user));
    area.levels().skip(above_the_name).collect::<Vec<_>>().join("/")
}

fn own_area(name: &str, user: &station::Callsign) -> Option<Area> {
    let path = path(name)?;
    let is_from_the_users_own = path.levels().next() == Some(INBOX) || path.is_of(user);
    let under = path.levels().skip(usize::from(is_from_the_users_own));
    std::iter::once(user.as_str()).chain(under).collect::<Vec<_>>().join("/").parse().ok()
}

fn path(name: &str) -> Option<Area> {
    format!("/{name}").parse().ok()
}

fn matches(pattern: &str, name: &str) -> bool {
    let name = name.as_bytes();
    let mut reached = vec![false; name.len() + 1];
    reached[0] = true;
    for wanted in pattern.bytes() {
        let is_wildcard = matches!(wanted, b'*' | b'%');
        let mut next = if is_wildcard { reached.clone() } else { vec![false; reached.len()] };
        for (at, &octet) in name.iter().enumerate() {
            next[at + 1] |= match wanted {
                b'*' => next[at],
                b'%' => next[at] && octet != b'/',
                _ => reached[at] && octet.eq_ignore_ascii_case(&wanted),
            };
        }
        reached = next;
    }
    reached[name.len()]
}

#[cfg(test)]
mod tests;
