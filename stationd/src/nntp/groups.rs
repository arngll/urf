// SPDX-License-Identifier: ISC

//! Newsgroup ↔ BBS category mapping.
//!
//! Maps BBS bulletin categories (e.g. "WX") to NNTP newsgroup names
//! (e.g. "bbs.wx") and vice versa.

use urf::types::message;

/// Information about an active newsgroup.
#[derive(Debug, Clone)]
pub(crate) struct GroupInfo {
    /// NNTP group name (e.g. "bbs.wx").
    pub name: String,
    /// Lowest article message ID.
    pub low: message::Id,
    /// Highest article message ID.
    pub high: message::Id,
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

/// List active groups from message headers.
///
/// Scans all non-killed bulletin headers and collects unique categories
/// with article counts and ID ranges.
pub(crate) fn list_active_groups(headers: &[message::Header]) -> Vec<GroupInfo> {
    use std::collections::HashMap;

    let mut groups: HashMap<String, (message::Id, message::Id)> = HashMap::new();

    for (hdr, category) in headers.iter().filter_map(|hdr| Some((hdr, category(hdr)?))) {
        let category = category.to_string();
        let entry = groups.entry(category).or_insert((hdr.id, hdr.id));
        if hdr.id < entry.0 {
            entry.0 = hdr.id;
        }
        if hdr.id > entry.1 {
            entry.1 = hdr.id;
        }
    }

    let mut result: Vec<GroupInfo> = groups
        .into_iter()
        .map(|(category, (low, high))| GroupInfo { name: category_to_group(&category), low, high })
        .collect();

    result.sort_by(|a, b| a.name.cmp(&b.name));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_live_bulletin_is_an_article() {
        let header = |msg_type, killed| message::Header {
            killed,
            ..urf::test_util::header(1, msg_type, "W1AW", "WX", "", jiff::Timestamp::UNIX_EPOCH)
        };
        assert_eq!(category(&header(message::Type::Bulletin, false)), Some(&"WX".into()));
        assert_eq!(category(&header(message::Type::Bulletin, true)), None);
        assert_eq!(category(&header(message::Type::Personal, false)), None);
        assert_eq!(category(&header(message::Type::Traffic, false)), None);
    }

    #[test]
    fn category_to_group_mapping() {
        assert_eq!(category_to_group("WX"), "bbs.wx");
        assert_eq!(category_to_group("DX"), "bbs.dx");
        assert_eq!(category_to_group("ALL"), "bbs.all");
    }

    #[test]
    fn group_to_category_mapping() {
        assert_eq!(group_to_category("bbs.wx"), Some("WX".into()));
        assert_eq!(group_to_category("bbs.dx"), Some("DX".into()));
        assert_eq!(group_to_category("bbs.all"), Some("ALL".into()));
    }

    #[test]
    fn invalid_group_prefix() {
        assert_eq!(group_to_category("alt.test"), None);
        assert_eq!(group_to_category("comp.lang.rust"), None);
        assert_eq!(group_to_category("wx"), None);
    }

    fn category_of(name: &str, low: u32, high: u32) -> Category {
        Category { name: name.into(), count: 1, low: message::Id(low), high: message::Id(high) }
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
        assert_eq!(groups[0].name, "bbs.wx");
        assert_eq!(groups[0].low, message::Id(1));
        assert_eq!(groups[0].high, message::Id(5));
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
        let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["bbs.a_", "bbs.ab", "bbs.dx", "bbs.emcomm", "bbs.wx"]);
    }
}
