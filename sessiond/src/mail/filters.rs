// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Message rejection/hold/badwords filtering engine.
//!
//! Supports REJ FROM/TO/AT/BID, HOLD FROM/TO/AT/BID, BADWORDS, FBB filter
//! rules, and WP bulletin filtering.

/// Configuration for message filtering.
#[derive(Debug, Clone, Default)]
pub struct FilterConfig {
    /// Reject messages FROM these callsign patterns.
    pub rej_from: Vec<String>,
    /// Reject messages TO these callsign patterns.
    pub rej_to: Vec<String>,
    /// Reject messages AT these BBS patterns.
    pub rej_at: Vec<String>,
    /// Reject messages with these BID patterns.
    pub rej_bid: Vec<String>,
    /// Hold messages FROM these callsign patterns.
    pub hold_from: Vec<String>,
    /// Hold messages TO these callsign patterns.
    pub hold_to: Vec<String>,
    /// Hold messages AT these BBS patterns.
    pub hold_at: Vec<String>,
    /// Hold messages with these BID patterns.
    pub hold_bid: Vec<String>,
    /// Bad words — if found in subject or body, message is held.
    pub bad_words: Vec<String>,
    /// Filter (reject) WP bulletin messages.
    pub filter_wp_bulls: bool,
    /// Don't validate FROM callsign format.
    pub dont_check_from_call: bool,
    /// FBB-style filter rules (R=reject, A=accept, H=hold).
    pub fbb_filters: Vec<FbbFilter>,
    /// Refuse all bulletin messages (type 'B').
    pub refuse_bulls: bool,
}

/// An FBB-style filter rule.
///
/// Action: 'R' = reject, 'A' = accept (override reject), 'H' = hold.
/// Fields are glob patterns; empty means "match any".
#[derive(Debug, Clone)]
pub struct FbbFilter {
    /// Action character: 'R', 'A', or 'H'.
    pub action: char,
    /// Message type filter: 'P', 'B', 'T', or '*' for any.
    pub msg_type: char,
    /// FROM callsign pattern (glob).
    pub from: String,
    /// AT/routing BBS pattern (glob).
    pub at: String,
    /// TO callsign pattern (glob).
    pub to: String,
    /// BID pattern (glob).
    pub bid: String,
    /// Maximum message length (0 = no limit).
    pub max_len: usize,
}

impl FilterConfig {
    /// Build filter configuration from mail config.
    pub fn from_mail_config(mail: &crate::types::config::MailConfig) -> Self {
        let f = &mail.filters;
        Self {
            rej_from: f.rej_from.clone(),
            rej_to: f.rej_to.clone(),
            rej_at: f.rej_at.clone(),
            rej_bid: f.rej_bid.clone(),
            hold_from: f.hold_from.clone(),
            hold_to: f.hold_to.clone(),
            hold_at: f.hold_at.clone(),
            hold_bid: f.hold_bid.clone(),
            bad_words: f.bad_words.clone(),
            filter_wp_bulls: f.filter_wp_bulls,
            dont_check_from_call: f.dont_check_from_call,
            refuse_bulls: f.refuse_bulls,
            fbb_filters: f
                .fbb_filters
                .iter()
                .map(|fb| FbbFilter {
                    action: fb.action,
                    msg_type: fb.msg_type,
                    from: fb.from.clone(),
                    at: fb.at.clone(),
                    to: fb.to.clone(),
                    bid: fb.bid.clone(),
                    max_len: fb.max_len,
                })
                .collect(),
        }
    }
}

/// Result of checking filters against a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterResult {
    /// Message passes all filters — accept normally.
    Accept,
    /// Message should be rejected (killed).
    Reject,
    /// Message should be held for sysop review.
    Hold,
}

/// Simple glob-style wildcard matching (C BPQ32 uses `*` and `?`).
///
/// `*` matches zero or more characters, `?` matches exactly one character.
/// Matching is case-insensitive.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.to_ascii_uppercase().chars().collect();
    let txt: Vec<char> = text.to_ascii_uppercase().chars().collect();
    wildcard_match_inner(&pat, &txt)
}

fn wildcard_match_inner(pat: &[char], txt: &[char]) -> bool {
    let mut pi = 0;
    let mut ti = 0;
    let mut star_pi = usize::MAX;
    let mut star_ti = 0;

    while ti < txt.len() {
        if pi < pat.len() && (pat[pi] == '?' || pat[pi] == txt[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == '*' {
            star_pi = pi;
            star_ti = ti;
            pi += 1;
        } else if star_pi != usize::MAX {
            pi = star_pi + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }

    pi == pat.len()
}

/// Check if any pattern in the list matches the text.
fn any_pattern_matches(patterns: &[String], text: &str) -> bool {
    patterns.iter().any(|p| wildcard_match(p, text))
}

/// Check rejection filters. Returns true if the message should be rejected.
pub fn check_rej_filters(config: &FilterConfig, from: &str, to: &str, at: &str, bid: &str) -> bool {
    if any_pattern_matches(&config.rej_from, from) {
        return true;
    }
    if any_pattern_matches(&config.rej_to, to) {
        return true;
    }
    if any_pattern_matches(&config.rej_at, at) {
        return true;
    }
    if any_pattern_matches(&config.rej_bid, bid) {
        return true;
    }
    false
}

/// Check hold filters. Returns true if the message should be held.
pub fn check_hold_filters(
    config: &FilterConfig,
    from: &str,
    to: &str,
    at: &str,
    bid: &str,
) -> bool {
    if any_pattern_matches(&config.hold_from, from) {
        return true;
    }
    if any_pattern_matches(&config.hold_to, to) {
        return true;
    }
    if any_pattern_matches(&config.hold_at, at) {
        return true;
    }
    if any_pattern_matches(&config.hold_bid, bid) {
        return true;
    }
    false
}

/// Check bad words in text. Returns true if any bad word is found.
/// Matching is case-insensitive substring search.
pub fn check_bad_words(config: &FilterConfig, text: &str) -> bool {
    if config.bad_words.is_empty() {
        return false;
    }
    let upper = text.to_ascii_uppercase();
    config.bad_words.iter().any(|w| upper.contains(&w.to_ascii_uppercase()))
}

/// Check FBB-style filters against a message.
///
/// Filters are evaluated in order. First matching filter wins.
/// If no filter matches, the message is accepted.
pub fn check_fbb_filters(
    filters: &[FbbFilter],
    msg_type_char: char,
    from: &str,
    to: &str,
    at: &str,
    bid: &str,
    msg_len: usize,
) -> FilterResult {
    for f in filters {
        // Check message type
        if f.msg_type != '*' && !f.msg_type.eq_ignore_ascii_case(&msg_type_char) {
            continue;
        }
        // Check patterns (empty = match any)
        if !f.from.is_empty() && !wildcard_match(&f.from, from) {
            continue;
        }
        if !f.to.is_empty() && !wildcard_match(&f.to, to) {
            continue;
        }
        if !f.at.is_empty() && !wildcard_match(&f.at, at) {
            continue;
        }
        if !f.bid.is_empty() && !wildcard_match(&f.bid, bid) {
            continue;
        }
        // Check max length
        if f.max_len > 0 && msg_len > f.max_len {
            continue;
        }
        // Match found — apply action
        return match f.action.to_ascii_uppercase() {
            'R' => FilterResult::Reject,
            'H' => FilterResult::Hold,
            'A' => FilterResult::Accept,
            _ => FilterResult::Accept,
        };
    }
    FilterResult::Accept
}

/// Check if a message addressed TO "WP" is a WP bulletin that should be filtered.
pub fn check_wp_bulletin_filter(config: &FilterConfig, to: &str) -> bool {
    config.filter_wp_bulls && to.eq_ignore_ascii_case("WP")
}

/// Run all filters against a message. Returns the overall filter result.
///
/// Priority: Reject > Hold > Accept.
/// FBB filters are checked first (first match wins), then simple filters.
#[allow(clippy::too_many_arguments)]
pub fn check_all_filters(
    config: &FilterConfig,
    msg_type_char: char,
    from: &str,
    to: &str,
    at: &str,
    bid: &str,
    subject: &str,
    body: &str,
    msg_len: usize,
) -> FilterResult {
    // Refuse all bulletins if configured
    if config.refuse_bulls && msg_type_char.eq_ignore_ascii_case(&'B') {
        return FilterResult::Reject;
    }

    // WP bulletin filter
    if check_wp_bulletin_filter(config, to) {
        return FilterResult::Reject;
    }

    // FBB filters (first match wins)
    if !config.fbb_filters.is_empty() {
        let fbb_result =
            check_fbb_filters(&config.fbb_filters, msg_type_char, from, to, at, bid, msg_len);
        if fbb_result != FilterResult::Accept {
            return fbb_result;
        }
    }

    // Simple rejection filters
    if check_rej_filters(config, from, to, at, bid) {
        return FilterResult::Reject;
    }

    // Bad words check (results in Hold)
    let combined_text = format!("{subject} {body}");
    if check_bad_words(config, &combined_text) {
        return FilterResult::Hold;
    }

    // Simple hold filters
    if check_hold_filters(config, from, to, at, bid) {
        return FilterResult::Hold;
    }

    FilterResult::Accept
}

/// Convert message type to the single-character code used by FBB filters.
pub fn msg_type_to_char(mt: crate::types::message::Type) -> char {
    use crate::types::message;
    match mt {
        message::Type::Personal => 'P',
        message::Type::Bulletin => 'B',
        message::Type::Traffic => 'T',
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_exact_match() {
        assert!(wildcard_match("HELLO", "HELLO"));
        assert!(wildcard_match("hello", "HELLO"));
        assert!(!wildcard_match("HELLO", "WORLD"));
    }

    #[test]
    fn wildcard_star() {
        assert!(wildcard_match("*", "anything"));
        assert!(wildcard_match("HEL*", "HELLO"));
        assert!(wildcard_match("*LLO", "HELLO"));
        assert!(wildcard_match("H*O", "HELLO"));
        assert!(wildcard_match("*", ""));
        assert!(wildcard_match("**", "X"));
    }

    #[test]
    fn wildcard_question() {
        assert!(wildcard_match("H?LLO", "HELLO"));
        assert!(wildcard_match("?????", "HELLO"));
        assert!(!wildcard_match("???", "HELLO"));
        assert!(!wildcard_match("??????", "HELLO"));
    }

    #[test]
    fn wildcard_combined() {
        assert!(wildcard_match("H?L*", "HELLO"));
        assert!(wildcard_match("*?O", "HELLO"));
        assert!(wildcard_match("H*L?O", "HELLO"));
    }

    #[test]
    fn wildcard_empty() {
        assert!(wildcard_match("", ""));
        assert!(!wildcard_match("", "X"));
        assert!(wildcard_match("*", ""));
    }

    #[test]
    fn rej_filter_from() {
        let config = FilterConfig { rej_from: vec!["SPAM*".into()], ..Default::default() };
        assert!(check_rej_filters(&config, "SPAMMER", "DEST", "BBS", "BID1"));
        assert!(!check_rej_filters(&config, "N7LEM", "DEST", "BBS", "BID1"));
    }

    #[test]
    fn rej_filter_to() {
        let config = FilterConfig { rej_to: vec!["JUNK".into()], ..Default::default() };
        assert!(check_rej_filters(&config, "N7LEM", "JUNK", "BBS", "BID1"));
        assert!(!check_rej_filters(&config, "N7LEM", "OK", "BBS", "BID1"));
    }

    #[test]
    fn rej_filter_at() {
        let config = FilterConfig { rej_at: vec!["BAD*".into()], ..Default::default() };
        assert!(check_rej_filters(&config, "N7LEM", "OK", "BADBBS", "BID1"));
    }

    #[test]
    fn rej_filter_bid() {
        let config = FilterConfig { rej_bid: vec!["DUP*".into()], ..Default::default() };
        assert!(check_rej_filters(&config, "N7LEM", "OK", "BBS", "DUP123"));
    }

    #[test]
    fn hold_filter_from() {
        let config = FilterConfig { hold_from: vec!["SUSPECT*".into()], ..Default::default() };
        assert!(check_hold_filters(&config, "SUSPECT1", "DEST", "BBS", "BID1"));
        assert!(!check_hold_filters(&config, "GOOD", "DEST", "BBS", "BID1"));
    }

    #[test]
    fn bad_words_found() {
        let config =
            FilterConfig { bad_words: vec!["SPAM".into(), "SCAM".into()], ..Default::default() };
        assert!(check_bad_words(&config, "this is a spam message"));
        assert!(check_bad_words(&config, "SCAM ALERT"));
        assert!(!check_bad_words(&config, "normal text here"));
    }

    #[test]
    fn bad_words_case_insensitive() {
        let config = FilterConfig { bad_words: vec!["BadWord".into()], ..Default::default() };
        assert!(check_bad_words(&config, "contains BADWORD in it"));
        assert!(check_bad_words(&config, "badword"));
    }

    #[test]
    fn bad_words_empty_list() {
        let config = FilterConfig::default();
        assert!(!check_bad_words(&config, "any text"));
    }

    #[test]
    fn fbb_filter_reject() {
        let filters = vec![FbbFilter {
            action: 'R',
            msg_type: 'B',
            from: "SPAM*".into(),
            to: String::new(),
            at: String::new(),
            bid: String::new(),
            max_len: 0,
        }];
        assert_eq!(
            check_fbb_filters(&filters, 'B', "SPAMMER", "WX", "WW", "BID1", 100),
            FilterResult::Reject
        );
    }

    #[test]
    fn fbb_filter_accept_override() {
        let filters = vec![
            FbbFilter {
                action: 'A',
                msg_type: 'B',
                from: "GOOD".into(),
                to: String::new(),
                at: String::new(),
                bid: String::new(),
                max_len: 0,
            },
            FbbFilter {
                action: 'R',
                msg_type: '*',
                from: String::new(),
                to: String::new(),
                at: String::new(),
                bid: String::new(),
                max_len: 0,
            },
        ];
        // GOOD matches first filter → Accept
        assert_eq!(
            check_fbb_filters(&filters, 'B', "GOOD", "WX", "WW", "BID1", 100),
            FilterResult::Accept
        );
        // Others hit second filter → Reject
        assert_eq!(
            check_fbb_filters(&filters, 'B', "OTHER", "WX", "WW", "BID1", 100),
            FilterResult::Reject
        );
    }

    #[test]
    fn fbb_filter_hold() {
        let filters = vec![FbbFilter {
            action: 'H',
            msg_type: 'P',
            from: String::new(),
            to: "SUSPECT".into(),
            at: String::new(),
            bid: String::new(),
            max_len: 0,
        }];
        assert_eq!(
            check_fbb_filters(&filters, 'P', "N7LEM", "SUSPECT", "", "", 100),
            FilterResult::Hold
        );
        // Different type — no match
        assert_eq!(
            check_fbb_filters(&filters, 'B', "N7LEM", "SUSPECT", "", "", 100),
            FilterResult::Accept
        );
    }

    #[test]
    fn fbb_filter_max_len() {
        let filters = vec![FbbFilter {
            action: 'R',
            msg_type: '*',
            from: String::new(),
            to: String::new(),
            at: String::new(),
            bid: String::new(),
            max_len: 500,
        }];
        // Under max_len → matches → reject
        assert_eq!(check_fbb_filters(&filters, 'B', "X", "Y", "Z", "", 400), FilterResult::Reject);
        // Over max_len → doesn't match → accept
        assert_eq!(check_fbb_filters(&filters, 'B', "X", "Y", "Z", "", 600), FilterResult::Accept);
    }

    #[test]
    fn fbb_filter_no_match() {
        let filters = vec![FbbFilter {
            action: 'R',
            msg_type: 'T',
            from: "NOBODY".into(),
            to: String::new(),
            at: String::new(),
            bid: String::new(),
            max_len: 0,
        }];
        assert_eq!(
            check_fbb_filters(&filters, 'B', "N7LEM", "WX", "", "", 100),
            FilterResult::Accept
        );
    }

    #[test]
    fn wp_bulletin_filter() {
        let config = FilterConfig { filter_wp_bulls: true, ..Default::default() };
        assert!(check_wp_bulletin_filter(&config, "WP"));
        assert!(check_wp_bulletin_filter(&config, "wp"));
        assert!(!check_wp_bulletin_filter(&config, "WX"));

        let config2 = FilterConfig::default();
        assert!(!check_wp_bulletin_filter(&config2, "WP"));
    }

    #[test]
    fn check_all_reject_wins() {
        let config = FilterConfig { rej_from: vec!["BAD*".into()], ..Default::default() };
        assert_eq!(
            check_all_filters(&config, 'P', "BADGUY", "DEST", "BBS", "BID1", "subj", "body", 100),
            FilterResult::Reject
        );
    }

    #[test]
    fn check_all_hold_from_bad_words() {
        let config = FilterConfig { bad_words: vec!["PROHIBITED".into()], ..Default::default() };
        assert_eq!(
            check_all_filters(
                &config,
                'P',
                "N7LEM",
                "DEST",
                "BBS",
                "BID1",
                "PROHIBITED topic",
                "body",
                100
            ),
            FilterResult::Hold
        );
    }

    #[test]
    fn check_all_hold_from_hold_filter() {
        let config = FilterConfig { hold_to: vec!["REVIEW*".into()], ..Default::default() };
        assert_eq!(
            check_all_filters(&config, 'B', "N7LEM", "REVIEW1", "WW", "BID1", "subj", "body", 100),
            FilterResult::Hold
        );
    }

    #[test]
    fn check_all_accept() {
        let config = FilterConfig::default();
        assert_eq!(
            check_all_filters(&config, 'P', "N7LEM", "VK2DOT", "NOAM", "", "Hello", "World", 100),
            FilterResult::Accept
        );
    }

    #[test]
    fn check_all_fbb_first() {
        // FBB filter rejects, but simple filter would hold — FBB wins
        let config = FilterConfig {
            fbb_filters: vec![FbbFilter {
                action: 'R',
                msg_type: '*',
                from: "N7LEM".into(),
                to: String::new(),
                at: String::new(),
                bid: String::new(),
                max_len: 0,
            }],
            hold_from: vec!["N7LEM".into()],
            ..Default::default()
        };
        assert_eq!(
            check_all_filters(&config, 'P', "N7LEM", "DEST", "", "", "subj", "body", 100),
            FilterResult::Reject
        );
    }

    #[test]
    fn msg_type_to_char_conversion() {
        use crate::types::message;
        assert_eq!(msg_type_to_char(message::Type::Personal), 'P');
        assert_eq!(msg_type_to_char(message::Type::Bulletin), 'B');
        assert_eq!(msg_type_to_char(message::Type::Traffic), 'T');
    }

    // --- M10: RefuseBulls tests ---

    #[test]
    fn refuse_bulls_rejects_bulletins() {
        let config = FilterConfig { refuse_bulls: true, ..Default::default() };
        assert_eq!(
            check_all_filters(&config, 'B', "N7LEM", "WX", "WW", "BID1", "subj", "body", 100),
            FilterResult::Reject
        );
    }

    #[test]
    fn refuse_bulls_allows_personal() {
        let config = FilterConfig { refuse_bulls: true, ..Default::default() };
        assert_eq!(
            check_all_filters(&config, 'P', "N7LEM", "VK2DOT", "", "", "subj", "body", 100),
            FilterResult::Accept
        );
    }

    #[test]
    fn refuse_bulls_allows_traffic() {
        let config = FilterConfig { refuse_bulls: true, ..Default::default() };
        assert_eq!(
            check_all_filters(&config, 'T', "N7LEM", "NTSVA", "", "", "subj", "body", 100),
            FilterResult::Accept
        );
    }

    #[test]
    fn refuse_bulls_disabled_allows_bulletins() {
        let config = FilterConfig { refuse_bulls: false, ..Default::default() };
        assert_eq!(
            check_all_filters(&config, 'B', "N7LEM", "WX", "WW", "BID1", "subj", "body", 100),
            FilterResult::Accept
        );
    }

    #[test]
    fn refuse_bulls_takes_priority_over_wp_filter() {
        // Both refuse_bulls and filter_wp_bulls set — refuse_bulls fires first
        let config =
            FilterConfig { refuse_bulls: true, filter_wp_bulls: true, ..Default::default() };
        // This is a WP bulletin — would match either filter
        assert_eq!(
            check_all_filters(&config, 'B', "N7LEM", "WP", "WW", "", "subj", "body", 100),
            FilterResult::Reject
        );
    }
}
