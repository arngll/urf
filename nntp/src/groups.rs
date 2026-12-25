// SPDX-License-Identifier: ISC

//! Newsgroup ↔ BBS category mapping.
//!
//! Maps BBS bulletin categories (e.g. "WX") to NNTP newsgroup names
//! (e.g. "bbs.wx") and vice versa.

use messagesd_client::message::Category;
use urf::types::message;

/// Information about an active newsgroup.
#[derive(Debug, Clone)]
pub(crate) struct GroupInfo {
    /// NNTP group name (e.g. "bbs.wx").
    pub name: String,
    pub category: String,
    /// Lowest article number.
    pub low: message::Number,
    /// Highest article number.
    pub high: message::Number,
}

pub(crate) fn category(hdr: &message::Header) -> Option<&message::Recipient> {
    hdr.category().filter(|_| !hdr.killed)
}

/// Convert a BBS bulletin category to an NNTP newsgroup name.
///
/// `"WX"` → `"bbs.wx"`
pub(crate) fn category_to_group(category: &str) -> String {
    format!("bbs.{}", category.to_ascii_lowercase())
}

/// Convert an NNTP newsgroup name back to a BBS category.
///
/// `"bbs.wx"` → `Some("WX")`
/// `"alt.test"` → `None`
pub(crate) fn group_to_category(group: &str) -> Option<message::Recipient> {
    group.strip_prefix("bbs.").filter(|category| !category.is_empty()).map(message::Recipient::from)
}

/// List active groups from the bulletin categories.
pub(crate) fn list_active_groups(categories: &[Category]) -> Vec<GroupInfo> {
    let mut result: Vec<GroupInfo> = categories
        .iter()
        .map(|category| GroupInfo {
            name: category_to_group(&category.name),
            category: category.name.to_string(),
            low: category.low,
            high: category.high,
        })
        .collect();
    result.sort_by(|a, b| a.name.cmp(&b.name));
    result
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use urf::types::message::testing::area;

    use super::*;

    #[test]
    fn only_a_live_bulletin_is_an_article() {
        let header = |msg_type, killed| message::Header {
            killed,
            ..urf::types::message::testing::header(
                1,
                msg_type,
                "W1AW",
                "WX",
                "",
                jiff::Timestamp::UNIX_EPOCH,
            )
        };
        assert_eq!(category(&header(message::Type::Bulletin, false)), Some(&"WX".into()));
        assert_eq!(category(&header(message::Type::Bulletin, true)), None);
        assert_eq!(category(&header(message::Type::Personal, false)), None);
        assert_eq!(category(&header(message::Type::Traffic, false)), None);
    }

    #[test]
    fn a_groups_name_is_bbs_and_its_areas_levels_in_lowercase_joined_with_dots() {
        assert_eq!(name_of(&area("/WX")), Some("bbs.wx".to_owned()));
        assert_eq!(name_of(&area("/WX/NE")), Some("bbs.wx.ne".to_owned()));
        assert_eq!(name_of(&area("/WX/NE/MA")), Some("bbs.wx.ne.ma".to_owned()));
    }

    #[test]
    fn an_area_with_a_dot_in_a_level_has_no_group() {
        assert_eq!(name_of(&area("/WX.NE")), None);
        assert_eq!(name_of(&area("/WX/N.E")), None);
    }

    #[test]
    fn a_groups_name_is_read_back_into_an_area_by_splitting_at_the_dots() {
        assert_eq!(area_of("bbs.wx"), Some(area("/WX")));
        assert_eq!(area_of("BBS.Wx.Ne"), Some(area("/WX/NE")));
        assert_eq!(area_of("bbs.n7lem.sent"), Some(area("/N7LEM/SENT")));
    }

    #[test]
    fn a_name_outside_bbs_or_with_an_empty_level_or_a_slash_names_no_area() {
        for name in ["alt.test", "wx", "bbs", "bbs.", "bbs..wx", "bbs.wx.", "bbs.wx/ne", "bbs./wx"]
        {
            assert_eq!(area_of(name), None, "{name}");
        }
    }

    #[test]
    fn a_group_is_a_bulletin_areas_by_either_of_its_names() {
        let wx = Group { name: "bbs.wx".to_owned(), category: "WX".into() };
        assert_eq!(Group::named("bbs.wx"), Some(wx.clone()));
        assert_eq!(Group::named("BBS.WX"), Some(wx.clone()));
        assert_eq!(Group::of(&"WX".into()), Some(wx));
        assert_eq!(Group::of(&"WX.NE".into()), None);
    }

    #[test]
    fn an_area_of_more_than_one_level_is_no_group() {
        assert_eq!(Group::named("bbs.n7lem.sent"), None);
        assert_eq!(Group::named("bbs.wx.ne"), None);
    }

    fn category_of(name: &str, low: u32, high: u32) -> Category {
        Category {
            name: name.into(),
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
    fn a_category_with_a_dot_in_its_name_is_not_listed() {
        let groups = list_active_groups(&[category_of("WX", 1, 3), category_of("WX.NE", 4, 4)]);
        let names: Vec<&str> = groups.iter().map(|g| g.group.name.as_str()).collect();
        assert_eq!(names, ["bbs.wx"]);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_groups_name_reads_back_as_its_area(path in "/[A-Z0-9_-]{1,8}(/[A-Z0-9_-]{1,8}){0,3}") {
            let written = area(&path);
            let name = name_of(&written).unwrap();
            prop_assert_eq!(area_of(&name), Some(written));
        }
    }
}
