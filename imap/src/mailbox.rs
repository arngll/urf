// SPDX-License-Identifier: ISC

use std::iter;

use bstr::BStr;
use internet_utils::percent;
use messagesd_client::Error;
use messagesd_client::message::Requester;
use urf::station;
use urf_mail::message::Area;

const INBOX: &str = "INBOX";

const BULLETINS: &str = "#bbs";

pub(crate) struct Mailboxes {
    user: station::Callsign,
    own: Vec<Area>,
    bulletin_areas: Vec<Area>,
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
        let made = made.into_iter().filter(|area| area.levels().nth(1) != Some(BStr::new(INBOX)));
        let own = [Area::of_user(&user), Area::sent_by(&user)].into_iter().chain(made).collect();
        let bulletin_areas = bulletin_areas.into_iter().filter(|area| !area.is_of(&user)).collect();
        Self { user, own, bulletin_areas }
    }

    pub(crate) fn find(&self, name: impl AsRef<[u8]>) -> Option<Area> {
        let area = area_named(name, &self.user)?;
        (self.own.contains(&area) || self.bulletin_areas.contains(&area)).then_some(area)
    }

    pub(crate) fn matching(&self, pattern: impl AsRef<[u8]>) -> Vec<Name> {
        let pattern = pattern.as_ref();
        if pattern.is_empty() {
            return vec![Name { text: String::new(), selectable: false }];
        }
        let mailbox = |area| Name { text: name_of(area, &self.user), selectable: true };
        let above_the_bulletin_areas = (!self.bulletin_areas.is_empty())
            .then(|| Name { text: BULLETINS.to_owned(), selectable: false });
        self.own
            .iter()
            .map(mailbox)
            .chain(above_the_bulletin_areas)
            .chain(self.bulletin_areas.iter().map(mailbox))
            .filter(|name| matches(pattern, &name.text))
            .collect()
    }
}

pub(crate) fn bulletins_prefix() -> String {
    format!("{BULLETINS}/")
}

fn name_of(area: &Area, user: &station::Callsign) -> String {
    if *area == Area::of_user(user) {
        return INBOX.to_owned();
    }
    if area.is_of(user) {
        return area.levels().skip(1).map(encoded).collect::<Vec<_>>().join("/");
    }
    let levels: Vec<String> = area.levels().map(encoded).collect();
    format!("{BULLETINS}/{}", levels.join("/"))
}

fn encoded(level: &BStr) -> String {
    percent::encode(level, |octet| octet.is_ascii_graphic() && !b"*&".contains(&octet))
}

pub(crate) fn area_named(name: impl AsRef<[u8]>, user: &station::Callsign) -> Option<Area> {
    let path = percent::area(name.as_ref().split(|octet| *octet == b'/'))?;
    let mut levels = path.levels().peekable();
    if levels.next_if(|top| top.eq_ignore_ascii_case(BULLETINS.as_bytes())).is_some() {
        let area: Area = Area::parse(bstr::join("/", levels)).ok()?;
        return (!area.is_of(user)).then_some(area);
    }
    let under = levels.skip_while(|level| **level == INBOX);
    Area::parse(bstr::join("/", iter::once(BStr::new(user.as_str())).chain(under))).ok()
}

fn matches(pattern: &[u8], name: &str) -> bool {
    let name = name.as_bytes();
    let mut reached = vec![false; name.len() + 1];
    reached[0] = true;
    for &wanted in pattern {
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
