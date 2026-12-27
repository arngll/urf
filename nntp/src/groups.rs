// SPDX-License-Identifier: ISC

//! Newsgroup ↔ BBS category mapping.
//!
//! Maps BBS bulletin categories (e.g. "WX") to NNTP newsgroup names
//! (e.g. "bbs.wx") and vice versa.

use internet_utils::percent;
use messagesd_client::message::Category;
use urf_mail::message::{self, Area, Recipient};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Group {
    /// NNTP group name (e.g. "bbs.wx").
    pub name: String,
    pub category: Recipient,
}

impl Group {
    pub(crate) fn of(category: &Recipient) -> Option<Self> {
        let name = name_of(&Area::addressed_to(category)?);
        Some(Self { name, category: category.clone() })
    }

    pub(crate) fn named(name: &str) -> Option<Self> {
        let area = area_of(name)?;
        let mut levels = area.levels();
        let category = Recipient::new(levels.next()?)?;
        if levels.next().is_some() {
            return None;
        }
        Self::of(&category)
    }
}

fn name_of(area: &Area) -> String {
    let mut name = "bbs".to_owned();
    for level in area.levels() {
        name.push('.');
        name += &percent::encode(&level.to_ascii_lowercase(), |octet| {
            octet.is_ascii_alphanumeric() || b"+-_".contains(&octet)
        });
    }
    name
}

fn area_of(name: &str) -> Option<Area> {
    let (top, levels) = name.split_once('.')?;
    if !top.eq_ignore_ascii_case("bbs") {
        return None;
    }
    percent::area(levels.split('.').map(str::as_bytes))
}

/// Information about an active newsgroup.
#[derive(Debug, Clone)]
pub(crate) struct GroupInfo {
    pub group: Group,
    /// Lowest article number.
    pub low: message::Number,
    /// Highest article number.
    pub high: message::Number,
}

pub(crate) fn category(hdr: &message::Header) -> Option<&message::Recipient> {
    hdr.category().filter(|_| !hdr.killed)
}

/// List active groups from the bulletin categories.
pub(crate) fn list_active_groups(categories: &[Category]) -> Vec<GroupInfo> {
    let mut result: Vec<GroupInfo> = categories
        .iter()
        .filter_map(|category| {
            let group = Group::of(&category.name)?;
            Some(GroupInfo { group, low: category.low, high: category.high })
        })
        .collect();
    result.sort_by(|a, b| a.group.name.cmp(&b.group.name));
    result
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use urf_mail::message::testing::{area, recipient};

    use super::*;

    #[test]
    fn only_a_live_bulletin_is_an_article() {
        let header = |msg_type, killed| message::Header {
            killed,
            ..urf_mail::message::testing::header(
                1,
                msg_type,
                "W1AW",
                "WX",
                "",
                jiff::Timestamp::UNIX_EPOCH,
            )
        };
        assert_eq!(category(&header(message::Type::Bulletin, false)), Some(&recipient("WX")));
        assert_eq!(category(&header(message::Type::Bulletin, true)), None);
        assert_eq!(category(&header(message::Type::Personal, false)), None);
        assert_eq!(category(&header(message::Type::Traffic, false)), None);
    }

    #[test]
    fn a_groups_name_is_bbs_and_its_areas_levels_in_lowercase_joined_with_dots() {
        assert_eq!(name_of(&area("/WX")), "bbs.wx");
        assert_eq!(name_of(&area("/WX/NE")), "bbs.wx.ne");
        assert_eq!(name_of(&area("/WX/NE/MA")), "bbs.wx.ne.ma");
    }

    #[test]
    fn an_octet_that_is_no_letter_digit_plus_minus_or_underscore_is_written_in_hex() {
        for (path, name) in [
            (&b"/WX.NE"[..], "bbs.wx%2Ene"),
            (b"/WX/N.E", "bbs.wx.n%2Ee"),
            (b"/M\xDCLLER", "bbs.m%DCller"),
            (b"/M\xC3\x9CLLER", "bbs.m%C3%9Cller"),
            (b"/AT&T", "bbs.at%26t"),
            (b"/50%", "bbs.50%25"),
            (b"/C++_X-1", "bbs.c++_x-1"),
        ] {
            assert_eq!(name_of(&area(path)), name);
            assert_eq!(area_of(name), Some(area(path)), "{name}");
        }
        assert_eq!(area_of("BBS.M%dcLLER"), Some(area(b"/M\xDCLLER")));
    }

    #[test]
    fn a_groups_name_is_read_back_into_an_area_by_splitting_at_the_dots() {
        assert_eq!(area_of("bbs.wx"), Some(area("/WX")));
        assert_eq!(area_of("BBS.Wx.Ne"), Some(area("/WX/NE")));
        assert_eq!(area_of("bbs.n7lem.sent"), Some(area("/N7LEM/SENT")));
    }

    #[test]
    fn a_name_outside_bbs_or_with_an_empty_level_or_a_slash_names_no_area() {
        for name in [
            "alt.test",
            "wx",
            "bbs",
            "bbs.",
            "bbs..wx",
            "bbs.wx.",
            "bbs.wx/ne",
            "bbs./wx",
            "bbs.wx%2Fne",
            "bbs.50%",
            "bbs.wx%2",
        ] {
            assert_eq!(area_of(name), None, "{name}");
        }
    }

    #[test]
    fn a_group_is_a_bulletin_areas_by_either_of_its_names() {
        let wx = Group { name: "bbs.wx".to_owned(), category: recipient("WX") };
        assert_eq!(Group::named("bbs.wx"), Some(wx.clone()));
        assert_eq!(Group::named("BBS.WX"), Some(wx.clone()));
        assert_eq!(Group::of(&recipient("WX")), Some(wx));
        let dotted = Group { name: "bbs.wx%2Ene".to_owned(), category: recipient("WX.NE") };
        assert_eq!(Group::of(&recipient("WX.NE")), Some(dotted.clone()));
        assert_eq!(Group::named("bbs.wx%2ene"), Some(dotted));
    }

    #[test]
    fn an_area_of_more_than_one_level_is_no_group() {
        assert_eq!(Group::named("bbs.n7lem.sent"), None);
        assert_eq!(Group::named("bbs.wx.ne"), None);
    }

    fn category_of(name: &str, low: u32, high: u32) -> Category {
        Category {
            name: recipient(name),
            count: 1,
            new: 1,
            low: message::Number::new(low).unwrap(),
            high: message::Number::new(high).unwrap(),
        }
    }

    #[test]
    fn list_from_empty() {
        let groups = list_active_groups(&[]);
        assert!(groups.is_empty());
    }

    #[test]
    fn list_single_category() {
        let groups = list_active_groups(&[category_of("WX", 1, 5)]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].group.name, "bbs.wx");
        assert_eq!(groups[0].low.get(), 1);
        assert_eq!(groups[0].high.get(), 5);
    }

    #[test]
    fn list_multiple_categories() {
        let groups = list_active_groups(&[
            category_of("A_", 6, 6),
            category_of("AB", 7, 7),
            category_of("DX", 2, 2),
            category_of("EMCOMM", 4, 4),
            category_of("WX", 1, 3),
        ]);
        let names: Vec<&str> = groups.iter().map(|g| g.group.name.as_str()).collect();
        assert_eq!(names, ["bbs.a_", "bbs.ab", "bbs.dx", "bbs.emcomm", "bbs.wx"]);
    }

    #[test]
    fn a_category_with_a_dot_in_its_name_is_listed_with_the_dot_in_hex() {
        let groups = list_active_groups(&[category_of("WX", 1, 3), category_of("WX.NE", 4, 4)]);
        let names: Vec<&str> = groups.iter().map(|g| g.group.name.as_str()).collect();
        assert_eq!(names, ["bbs.wx", "bbs.wx%2Ene"]);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_groups_name_is_ascii_and_reads_back_as_its_area(
            levels in prop::collection::vec(urf_mail::message::testing::level(), 1..5),
        ) {
            let written = Area::parse(levels.join(&b'/')).unwrap();
            let name = name_of(&written);
            prop_assert!(name.is_ascii());
            prop_assert_eq!(area_of(&name), Some(written));
        }
    }
}
