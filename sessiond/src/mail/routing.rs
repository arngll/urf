// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Message routing engine — determines which forward remotes should receive each message.
//!
//! Uses hierarchical addressing, TO/AT matching, and remote configuration
//! to produce a list of remote station identifiers for each message.

use crate::types::config::ForwardRemoteConfig;
use crate::types::{message, station};

use crate::store::{profile, wp};

/// Parse a hierarchical address string into components.
///
/// E.g. "VK2DOT.NSW.AUS.OC" → ["VK2DOT", "NSW", "AUS", "OC"]
pub fn parse_ha(ha: &str) -> Vec<String> {
    ha.split('.').map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty()).collect()
}

/// Check if a message's hierarchical address matches a partner's HA pattern.
///
/// The pattern is a hierarchical address. A message matches if the pattern
/// is a suffix of or equal to the message's HA (right-to-left matching).
///
/// E.g. pattern "AUS.OC" matches message HA "VK2DOT.NSW.AUS.OC"
/// because the rightmost components match.
pub fn ha_matches(msg_ha: &str, pattern: &str) -> bool {
    let msg_parts = parse_ha(msg_ha);
    let pat_parts = parse_ha(pattern);

    if pat_parts.is_empty() {
        return false;
    }

    // The pattern must match the rightmost components of the message HA
    if pat_parts.len() > msg_parts.len() {
        return false;
    }

    let msg_suffix = &msg_parts[msg_parts.len() - pat_parts.len()..];
    msg_suffix == pat_parts.as_slice()
}

/// Calculate HA match depth (how many levels match). Higher = more specific.
/// Returns 0 if no match.
pub fn ha_match_depth(msg_ha: &str, pattern: &str) -> usize {
    let msg_parts = parse_ha(msg_ha);
    let pat_parts = parse_ha(pattern);

    if pat_parts.is_empty() || pat_parts.len() > msg_parts.len() {
        return 0;
    }

    let msg_suffix = &msg_parts[msg_parts.len() - pat_parts.len()..];
    if msg_suffix == pat_parts.as_slice() { pat_parts.len() } else { 0 }
}

/// Route a message to the appropriate forward remotes.
///
/// Returns a Vec of remote station identifiers that should receive the message.
/// If the message has no AT field, profile and WP databases are consulted
/// to auto-fill the destination BBS for personal messages.
///
/// Priority: AT match → HA match → Profile HomeBBS → WP HomeBBS
pub fn route_message(
    msg: &message::Header,
    partners: &[ForwardRemoteConfig],
    local: &str,
    wp: Option<&dyn wp::Store>,
) -> Vec<station::Id> {
    route_message_with_profiles(msg, partners, local, wp, None)
}

/// Route a message with optional profile store for HomeBBS lookup.
pub fn route_message_with_profiles(
    msg: &message::Header,
    partners: &[ForwardRemoteConfig],
    local: &str,
    wp: Option<&dyn wp::Store>,
    profiles: Option<&dyn profile::Store>,
) -> Vec<station::Id> {
    let _ = local; // reserved for future use

    match msg.msg_type {
        message::Type::Personal | message::Type::Traffic => {
            let result = route_personal(msg, partners);
            if !result.is_empty() {
                return result;
            }
            // If no match and AT is empty, try Profile HomeBBS then WP HomeBBS
            if msg.at.is_empty() {
                // 1. Try profile HomeBBS
                if let Some(profiles) = profiles
                    && let Some(homebbs) = profiles.lookup_homebbs(&msg.to).ok().flatten()
                {
                    let mut p_msg = msg.clone();
                    p_msg.at = homebbs.to_string();
                    let result = route_personal(&p_msg, partners);
                    if !result.is_empty() {
                        return result;
                    }
                }
                // 2. Try WP HomeBBS
                if let Some(wp) = wp
                    && let Some(homebbs) = wp.lookup_homebbs(&msg.to).ok().flatten()
                {
                    let mut wp_msg = msg.clone();
                    wp_msg.at = homebbs.to_string();
                    return route_personal(&wp_msg, partners);
                }
            }
            result
        }
        message::Type::Bulletin => route_bulletin(msg, partners),
    }
}

/// Route a personal message.
///
/// Priority order:
/// 1. Exact TO match in remote's to_calls
/// 2. AT match in remote's at_calls
/// 3. HA pattern match (best depth wins)
fn route_personal(msg: &message::Header, partners: &[ForwardRemoteConfig]) -> Vec<station::Id> {
    let to_upper = msg.to.to_ascii_uppercase();
    let at_upper = msg.at.to_ascii_uppercase();

    // 1. Check TO calls — if any remote has an exact TO match, only that remote gets it
    let mut to_matches: Vec<station::Id> = Vec::new();
    for partner in partners {
        if partner.to_calls.iter().any(|c| c == &to_upper)
            && let Some(id) = &partner.id
        {
            to_matches.push(id.clone());
        }
    }
    if !to_matches.is_empty() {
        return to_matches;
    }

    // 2. Check AT calls
    if !at_upper.is_empty() {
        let mut at_matches: Vec<station::Id> = Vec::new();
        for partner in partners {
            if partner.at_calls.iter().any(|c| c == &at_upper)
                && let Some(id) = &partner.id
            {
                at_matches.push(id.clone());
            }
        }
        if !at_matches.is_empty() {
            return at_matches;
        }
    }

    // 3. HA pattern match — best depth wins
    if !at_upper.is_empty() {
        let ha_patterns = partners
            .iter()
            .filter(|p| !p.ha_patterns_personal.is_empty() || !p.ha_patterns.is_empty());

        let mut best_depth = 0;
        let mut best_ids: Vec<station::Id> = Vec::new();

        for partner in ha_patterns {
            // Check personal-specific patterns first, then general
            let patterns = if !partner.ha_patterns_personal.is_empty() {
                &partner.ha_patterns_personal
            } else {
                &partner.ha_patterns
            };

            for pattern in patterns {
                let depth = ha_match_depth(&at_upper, pattern);
                if depth > best_depth {
                    best_depth = depth;
                    best_ids = partner.id.iter().cloned().collect();
                } else if depth == best_depth
                    && depth > 0
                    && let Some(id) = &partner.id
                {
                    best_ids.push(id.clone());
                }
            }
        }

        if !best_ids.is_empty() {
            return best_ids;
        }
    }

    Vec::new()
}

/// Route a bulletin message — flood to all remotes whose HA patterns match.
fn route_bulletin(msg: &message::Header, partners: &[ForwardRemoteConfig]) -> Vec<station::Id> {
    let at_upper = msg.at.to_ascii_uppercase();

    let mut result = Vec::new();

    for partner in partners {
        if partner.personal_only {
            continue;
        }
        let Some(id) = &partner.id else {
            continue;
        };

        // If message has no AT, forward to all non-personal-only remotes
        if at_upper.is_empty() {
            result.push(id.clone());
            continue;
        }

        // Check HA patterns
        for pattern in &partner.ha_patterns {
            if ha_matches(&at_upper, pattern) {
                result.push(id.clone());
                break;
            }
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use crate::store::profile::Store as _;
    use crate::store::wp::Store as _;
    use crate::types::message;
    use crate::types::station;

    fn make_header(msg_type: message::Type, from: &str, to: &str, at: &str) -> message::Header {
        message::Header {
            id: message::Id(1),
            msg_type,
            from: from.into(),
            to: to.into(),
            at: at.into(),
            bid: String::new(),
            subject: "Test".into(),
            body_length: 10,
            created: Timestamp::UNIX_EPOCH,
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        }
    }

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn make_partner(call: &str) -> ForwardRemoteConfig {
        ForwardRemoteConfig { id: Some(station::Id::parse(call).unwrap()), ..Default::default() }
    }

    // --- HA parsing tests ---

    #[test]
    fn parse_ha_basic() {
        assert_eq!(parse_ha("VK2DOT.NSW.AUS.OC"), vec!["VK2DOT", "NSW", "AUS", "OC"]);
    }

    #[test]
    fn parse_ha_single() {
        assert_eq!(parse_ha("NOAM"), vec!["NOAM"]);
    }

    #[test]
    fn parse_ha_empty() {
        assert!(parse_ha("").is_empty());
    }

    #[test]
    fn parse_ha_case_insensitive() {
        assert_eq!(parse_ha("noam.usa"), vec!["NOAM", "USA"]);
    }

    // --- HA matching tests ---

    #[test]
    fn ha_matches_exact() {
        assert!(ha_matches("NOAM.USA", "NOAM.USA"));
    }

    #[test]
    fn ha_matches_suffix() {
        assert!(ha_matches("VK2DOT.NSW.AUS.OC", "AUS.OC"));
        assert!(ha_matches("VK2DOT.NSW.AUS.OC", "OC"));
    }

    #[test]
    fn ha_matches_full() {
        assert!(ha_matches("VK2DOT.NSW.AUS.OC", "VK2DOT.NSW.AUS.OC"));
    }

    #[test]
    fn ha_no_match() {
        assert!(!ha_matches("NOAM.USA", "EUR"));
        assert!(!ha_matches("NOAM.USA", "NOAM.EUR"));
    }

    #[test]
    fn ha_pattern_longer_than_msg() {
        assert!(!ha_matches("USA", "NOAM.USA"));
    }

    #[test]
    fn ha_match_depth_values() {
        assert_eq!(ha_match_depth("VK2DOT.NSW.AUS.OC", "OC"), 1);
        assert_eq!(ha_match_depth("VK2DOT.NSW.AUS.OC", "AUS.OC"), 2);
        assert_eq!(ha_match_depth("VK2DOT.NSW.AUS.OC", "NSW.AUS.OC"), 3);
        assert_eq!(ha_match_depth("VK2DOT.NSW.AUS.OC", "EUR"), 0);
    }

    // --- Personal routing tests ---

    #[test]
    fn personal_to_exact_match() {
        let mut p = make_partner("W1AW");
        p.to_calls = vec!["N7LEM".into()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = route_message(&msg, &[p], "TEST", None);
        assert_eq!(result, vec![id("W1AW")]);
    }

    #[test]
    fn personal_to_no_match() {
        let mut p = make_partner("W1AW");
        p.to_calls = vec!["N7LEM".into()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "UNKNOWN", "");
        let result = route_message(&msg, &[p], "TEST", None);
        assert!(result.is_empty());
    }

    #[test]
    fn personal_at_match() {
        let mut p = make_partner("W1AW");
        p.at_calls = vec!["NOAM".into()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "NOAM");
        let result = route_message(&msg, &[p], "TEST", None);
        assert_eq!(result, vec![id("W1AW")]);
    }

    #[test]
    fn personal_ha_match() {
        let mut p0 = make_partner("W1AW");
        p0.ha_patterns = vec!["USA".into()];

        let mut p1 = make_partner("VK2DOT");
        p1.ha_patterns = vec!["AUS.OC".into()];

        let msg = make_header(message::Type::Personal, "TEST", "USER", "NSW.AUS.OC");
        let result = route_message(&msg, &[p0, p1], "TEST", None);
        assert_eq!(result, vec![id("VK2DOT")]); // AUS.OC matches with depth 2
    }

    #[test]
    fn personal_ha_best_depth_wins() {
        let mut p0 = make_partner("W1AW");
        p0.ha_patterns = vec!["OC".into()]; // depth 1

        let mut p1 = make_partner("VK2DOT");
        p1.ha_patterns = vec!["AUS.OC".into()]; // depth 2

        let msg = make_header(message::Type::Personal, "TEST", "USER", "NSW.AUS.OC");
        let result = route_message(&msg, &[p0, p1], "TEST", None);
        assert_eq!(result, vec![id("VK2DOT")]); // depth 2 > depth 1
    }

    #[test]
    fn personal_to_takes_priority_over_ha() {
        let mut p0 = make_partner("W1AW");
        p0.to_calls = vec!["N7LEM".into()];

        let mut p1 = make_partner("VK2DOT");
        p1.ha_patterns = vec!["USA".into()];

        let msg = make_header(message::Type::Personal, "TEST", "N7LEM", "NOAM.USA");
        let result = route_message(&msg, &[p0, p1], "TEST", None);
        assert_eq!(result, vec![id("W1AW")]); // TO match takes priority
    }

    // --- Bulletin routing tests ---

    #[test]
    fn bulletin_flood_ha_match() {
        let mut p0 = make_partner("W1AW");
        p0.ha_patterns = vec!["USA".into()];

        let mut p1 = make_partner("VK2DOT");
        p1.ha_patterns = vec!["AUS.OC".into()];

        let msg = make_header(message::Type::Bulletin, "TEST", "WX", "NOAM.USA");
        let result = route_message(&msg, &[p0, p1], "TEST", None);
        assert_eq!(result, vec![id("W1AW")]); // Only USA matches
    }

    #[test]
    fn bulletin_flood_multiple_matches() {
        let mut p0 = make_partner("W1AW");
        p0.ha_patterns = vec!["WW".into()];

        let mut p1 = make_partner("VK2DOT");
        p1.ha_patterns = vec!["WW".into()];

        let msg = make_header(message::Type::Bulletin, "TEST", "WX", "WW");
        let result = route_message(&msg, &[p0, p1], "TEST", None);
        assert_eq!(result, vec![id("W1AW"), id("VK2DOT")]); // Both match
    }

    #[test]
    fn bulletin_no_at_floods_all() {
        let p0 = make_partner("W1AW");
        let p1 = make_partner("VK2DOT");

        let msg = make_header(message::Type::Bulletin, "TEST", "WX", "");
        let result = route_message(&msg, &[p0, p1], "TEST", None);
        assert_eq!(result, vec![id("W1AW"), id("VK2DOT")]);
    }

    #[test]
    fn bulletin_personal_only_skipped() {
        let p0 = make_partner("W1AW");

        let mut p1 = make_partner("VK2DOT");
        p1.personal_only = true;

        let msg = make_header(message::Type::Bulletin, "TEST", "WX", "");
        let result = route_message(&msg, &[p0, p1], "TEST", None);
        assert_eq!(result, vec![id("W1AW")]); // Only p0, p1 is personal_only
    }

    // --- Traffic routing ---

    #[test]
    fn traffic_routes_like_personal() {
        let mut p = make_partner("W1AW");
        p.to_calls = vec!["N7LEM".into()];

        let msg = make_header(message::Type::Traffic, "VK2DOT", "N7LEM", "");
        let result = route_message(&msg, &[p], "TEST", None);
        assert_eq!(result, vec![id("W1AW")]);
    }

    #[test]
    fn personal_ha_personal_patterns() {
        let mut p = make_partner("W1AW");
        p.ha_patterns = vec!["USA".into()];
        p.ha_patterns_personal = vec!["NOAM.USA".into()]; // more specific

        let msg = make_header(message::Type::Personal, "TEST", "USER", "NOAM.USA");
        let result = route_message(&msg, &[p], "TEST", None);
        assert_eq!(result, vec![id("W1AW")]);
    }

    // --- WP routing fallback tests ---

    fn make_wp_store(dir: &tempfile::TempDir, enabled: bool) -> crate::store::wp::Handle {
        crate::store::wp::Handle::open(&dir.path().join("wp.db"), enabled).unwrap()
    }

    #[test]
    fn wp_lookup_fills_empty_at() {
        use tempfile::TempDir;
        use crate::types::wp;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir, true);

        // Add WP record for N7LEM → home BBS is W1AW
        wp.update(
            "N7LEM",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("W1AW".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        // Partner that routes to W1AW via AT match
        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".into()];

        // Message to N7LEM with no AT — should find W1AW via WP
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = route_message(&msg, &[p], "TEST", Some(&wp));
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn wp_lookup_not_used_when_at_present() {
        use tempfile::TempDir;
        use crate::types::wp;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir, true);
        wp.update(
            "N7LEM",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("W1AW".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        let mut p = make_partner("RELAY");
        p.at_calls = vec!["VK2RZ".into()];

        // Message with AT already set — WP not consulted
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "VK2RZ");
        let result = route_message(&msg, &[p], "TEST", Some(&wp));
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn wp_lookup_no_record_returns_empty() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir, true);

        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".into()];

        // Message to unknown call — WP has no record
        let msg = make_header(message::Type::Personal, "VK2DOT", "UNKNOWN", "");
        let result = route_message(&msg, &[p], "TEST", Some(&wp));
        assert!(result.is_empty());
    }

    #[test]
    fn wp_lookup_with_ha_patterns() {
        use tempfile::TempDir;
        use crate::types::wp;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir, true);
        wp.update(
            "N7LEM",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("W1AW.NOAM.USA".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        let mut p = make_partner("RELAY");
        p.ha_patterns = vec!["USA".into()];

        // Message to N7LEM with no AT — WP gives "W1AW.NOAM.USA", matches HA pattern "USA"
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = route_message(&msg, &[p], "TEST", Some(&wp));
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn wp_lookup_traffic_routes_like_personal() {
        use tempfile::TempDir;
        use crate::types::wp;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir, true);
        wp.update(
            "N7LEM",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("W1AW".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".into()];

        let msg = make_header(message::Type::Traffic, "VK2DOT", "N7LEM", "");
        let result = route_message(&msg, &[p], "TEST", Some(&wp));
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn wp_none_has_no_effect() {
        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".into()];

        // No WP, no AT — can't route
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = route_message(&msg, &[p], "TEST", None);
        assert!(result.is_empty());
    }

    // --- Profile HomeBBS routing tests ---

    fn make_profile_store(dir: &tempfile::TempDir) -> crate::store::profile::Handle {
        crate::store::profile::Handle::open(&dir.path().join("profiles.db")).unwrap()
    }

    #[test]
    fn profile_homebbs_fills_empty_at() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let profiles = make_profile_store(&dir);
        let mut p = profiles.get_or_create("N7LEM", Timestamp::from_second(1000).unwrap()).unwrap();
        p.homebbs = "W1AW".into();
        profiles.put(p).unwrap();

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["W1AW".into()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = route_message_with_profiles(&msg, &[partner], "TEST", None, Some(&profiles));
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn profile_homebbs_takes_priority_over_wp() {
        use tempfile::TempDir;
        use crate::types::wp;

        let dir = TempDir::new().unwrap();

        // Profile says N7LEM's home BBS is "PROFILE_BBS"
        let profiles = make_profile_store(&dir);
        let mut p = profiles.get_or_create("N7LEM", Timestamp::from_second(1000).unwrap()).unwrap();
        p.homebbs = "PROFILE_BBS".into();
        profiles.put(p).unwrap();

        // WP says N7LEM's home BBS is "WP_BBS"
        let wp = make_wp_store(&dir, true);
        wp.update(
            "N7LEM",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("WP_BBS".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        // Partner routes to PROFILE_BBS
        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["PROFILE_BBS".into()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result =
            route_message_with_profiles(&msg, &[partner], "TEST", Some(&wp), Some(&profiles));
        assert_eq!(result, vec![id("RELAY")]); // Profile HB used, not WP
    }

    #[test]
    fn profile_homebbs_falls_back_to_wp() {
        use tempfile::TempDir;
        use crate::types::wp;

        let dir = TempDir::new().unwrap();

        // Profile exists but no homebbs set
        let profiles = make_profile_store(&dir);
        profiles.get_or_create("N7LEM", Timestamp::from_second(1000).unwrap()).unwrap();

        // WP has a homebbs
        let wp = make_wp_store(&dir, true);
        wp.update(
            "N7LEM",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("WP_BBS".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["WP_BBS".into()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result =
            route_message_with_profiles(&msg, &[partner], "TEST", Some(&wp), Some(&profiles));
        assert_eq!(result, vec![id("RELAY")]); // WP fallback works
    }

    #[test]
    fn no_homebbs_leaves_routing_unchanged() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let profiles = make_profile_store(&dir);

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["W1AW".into()];

        // No profile, no WP — can't route
        let msg = make_header(message::Type::Personal, "VK2DOT", "UNKNOWN", "");
        let result = route_message_with_profiles(&msg, &[partner], "TEST", None, Some(&profiles));
        assert!(result.is_empty());
    }
}
