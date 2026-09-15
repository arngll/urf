// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Newsgroup ↔ BBS category mapping.
//!
//! Maps BBS bulletin categories (e.g. "WX") to NNTP newsgroup names
//! (e.g. "bbs.wx") and vice versa.

use crate::types::message;

/// Information about an active newsgroup.
#[derive(Debug, Clone)]
pub struct GroupInfo {
    /// NNTP group name (e.g. "bbs.wx").
    pub name: String,
    /// BBS category (e.g. "WX").
    pub category: String,
    /// Number of articles in this group.
    pub article_count: usize,
    /// Lowest article message ID.
    pub low: message::Id,
    /// Highest article message ID.
    pub high: message::Id,
}

/// Convert a BBS bulletin category to an NNTP newsgroup name.
///
/// `"WX"` → `"bbs.wx"`
pub fn is_article(hdr: &message::Header) -> bool {
    hdr.msg_type == message::Type::Bulletin && !hdr.killed
}

pub fn category_to_group(category: &str) -> String {
    format!("bbs.{}", category.to_ascii_lowercase())
}

/// Convert an NNTP newsgroup name back to a BBS category.
///
/// `"bbs.wx"` → `Some("WX")`
/// `"alt.test"` → `None`
pub fn group_to_category(group: &str) -> Option<String> {
    group.strip_prefix("bbs.").map(|cat| cat.to_ascii_uppercase())
}

/// List active groups from message headers.
///
/// Scans all non-killed bulletin headers and collects unique categories
/// with article counts and ID ranges.
pub fn list_active_groups(headers: &[message::Header]) -> Vec<GroupInfo> {
    use std::collections::HashMap;

    let mut groups: HashMap<String, (usize, message::Id, message::Id)> = HashMap::new();

    for hdr in headers {
        if hdr.killed {
            continue;
        }
        if hdr.msg_type != message::Type::Bulletin {
            continue;
        }

        let category = hdr.to.to_ascii_uppercase();
        let entry = groups.entry(category).or_insert((0, hdr.id, hdr.id));
        entry.0 += 1;
        if hdr.id < entry.1 {
            entry.1 = hdr.id;
        }
        if hdr.id > entry.2 {
            entry.2 = hdr.id;
        }
    }

    let mut result: Vec<GroupInfo> = groups
        .into_iter()
        .map(|(category, (count, low, high))| GroupInfo {
            name: category_to_group(&category),
            category,
            article_count: count,
            low,
            high,
        })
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
            id: message::Id(1),
            msg_type,
            from: "W1AW".into(),
            to: "WX".into(),
            at: String::new(),
            bid: String::new(),
            subject: String::new(),
            body_length: 0,
            created: jiff::Timestamp::UNIX_EPOCH,
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed,
            held: false,
            delivered: false,
        };
        assert!(is_article(&header(message::Type::Bulletin, false)));
        assert!(!is_article(&header(message::Type::Bulletin, true)));
        assert!(!is_article(&header(message::Type::Personal, false)));
        assert!(!is_article(&header(message::Type::Traffic, false)));
    }
    fn make_bulletin(id: message::Id, category: &str) -> message::Header {
        message::Header {
            id,
            msg_type: message::Type::Bulletin,
            from: "N7LEM".into(),
            to: category.into(),
            at: String::new(),
            bid: String::new(),
            subject: "Test".into(),
            body_length: 0,
            created: jiff::Timestamp::UNIX_EPOCH,
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        }
    }

    fn make_personal(id: message::Id) -> message::Header {
        message::Header {
            id,
            msg_type: message::Type::Personal,
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            at: String::new(),
            bid: String::new(),
            subject: "Test".into(),
            body_length: 0,
            created: jiff::Timestamp::UNIX_EPOCH,
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        }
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

    #[test]
    fn list_from_empty() {
        let groups = list_active_groups(&[]);
        assert!(groups.is_empty());
    }

    #[test]
    fn list_single_category() {
        let headers = vec![
            make_bulletin(message::Id(1), "WX"),
            make_bulletin(message::Id(3), "WX"),
            make_bulletin(message::Id(5), "WX"),
        ];
        let groups = list_active_groups(&headers);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "bbs.wx");
        assert_eq!(groups[0].category, "WX");
        assert_eq!(groups[0].article_count, 3);
        assert_eq!(groups[0].low, message::Id(1));
        assert_eq!(groups[0].high, message::Id(5));
    }

    #[test]
    fn list_multiple_categories() {
        let headers = vec![
            make_bulletin(message::Id(1), "WX"),
            make_bulletin(message::Id(2), "DX"),
            make_bulletin(message::Id(3), "WX"),
            make_bulletin(message::Id(4), "EMCOMM"),
        ];
        let groups = list_active_groups(&headers);
        assert_eq!(groups.len(), 3);
        // Should be sorted alphabetically
        assert_eq!(groups[0].name, "bbs.dx");
        assert_eq!(groups[1].name, "bbs.emcomm");
        assert_eq!(groups[2].name, "bbs.wx");
    }

    #[test]
    fn killed_excluded() {
        let mut hdr = make_bulletin(message::Id(1), "WX");
        hdr.killed = true;
        let headers = vec![hdr, make_bulletin(message::Id(2), "WX")];
        let groups = list_active_groups(&headers);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].article_count, 1);
        assert_eq!(groups[0].low, message::Id(2));
    }

    #[test]
    fn personal_excluded() {
        let headers = vec![make_personal(message::Id(1)), make_bulletin(message::Id(2), "WX")];
        let groups = list_active_groups(&headers);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].category, "WX");
    }
}
