// SPDX-License-Identifier: MIT

//! What a message must pass before it is kept: the operator's filters.
//!
//! Design: [mail-filters](/docs/design/mail-filters.md)

#[derive(Debug, Clone, Default)]
pub struct FilterConfig {
    pub rej_from: Vec<String>,
    pub rej_to: Vec<String>,
    pub rej_at: Vec<String>,
    pub rej_bid: Vec<String>,
    pub hold_from: Vec<String>,
    pub hold_to: Vec<String>,
    pub hold_at: Vec<String>,
    pub hold_bid: Vec<String>,
    pub bad_words: Vec<String>,
    pub filter_wp_bulls: bool,
    pub dont_check_from_call: bool,
    pub fbb_filters: Vec<FbbFilter>,
    pub refuse_bulls: bool,
}

#[derive(Debug, Clone)]
pub struct FbbFilter {
    pub action: char,
    pub msg_type: char,
    pub from: String,
    pub at: String,
    pub to: String,
    pub bid: String,
    pub max_len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterResult {
    Accept,
    Reject,
    Hold,
}

#[derive(Debug, Clone, Copy)]
pub struct Message<'a> {
    pub kind: char,
    pub from: &'a str,
    pub to: &'a str,
    pub at: &'a str,
    pub bid: &'a str,
    pub subject: &'a str,
    pub body: &'a str,
    pub length: usize,
}

impl FbbFilter {
    fn says(&self) -> FilterResult {
        match self.action.to_ascii_uppercase() {
            'R' => FilterResult::Reject,
            'H' => FilterResult::Hold,
            _ => FilterResult::Accept,
        }
    }

    fn matches(&self, message: &Message<'_>) -> bool {
        let named = |pattern: &str, text: &str| pattern.is_empty() || wildcard_match(pattern, text);
        (self.msg_type == '*' || self.msg_type.eq_ignore_ascii_case(&message.kind))
            && named(&self.from, message.from)
            && named(&self.to, message.to)
            && named(&self.at, message.at)
            && named(&self.bid, message.bid)
            && (self.max_len == 0 || message.length >= self.max_len)
    }
}

pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.to_ascii_uppercase().chars().collect();
    let text: Vec<char> = text.to_ascii_uppercase().chars().collect();
    matches_from(&pattern, &text)
}

fn matches_from(pattern: &[char], text: &[char]) -> bool {
    match pattern.split_first() {
        None => text.is_empty(),
        Some(('*', rest)) => (0..=text.len()).any(|at| matches_from(rest, &text[at..])),
        Some(('?', rest)) => !text.is_empty() && matches_from(rest, &text[1..]),
        Some((one, rest)) => match text.split_first() {
            Some((first, more)) if first == one => matches_from(rest, more),
            _ => false,
        },
    }
}

fn any(patterns: &[String], text: &str) -> bool {
    patterns.iter().any(|pattern| wildcard_match(pattern, text))
}

impl FilterConfig {
    fn rejects(&self, message: &Message<'_>) -> bool {
        any(&self.rej_from, message.from)
            || any(&self.rej_to, message.to)
            || any(&self.rej_at, message.at)
            || (!message.bid.is_empty() && any(&self.rej_bid, message.bid))
    }

    fn holds(&self, message: &Message<'_>) -> bool {
        any(&self.hold_from, message.from)
            || any(&self.hold_to, message.to)
            || any(&self.hold_at, message.at)
            || (!message.bid.is_empty() && any(&self.hold_bid, message.bid))
    }

    fn says_a_bad_word(&self, message: &Message<'_>) -> bool {
        let said = format!("{} {}", message.subject, message.body).to_ascii_uppercase();
        self.bad_words.iter().any(|word| said.contains(&word.to_ascii_uppercase()))
    }

    fn refuses(&self, message: &Message<'_>) -> bool {
        (self.refuse_bulls && message.kind.eq_ignore_ascii_case(&'B'))
            || (self.filter_wp_bulls && message.to.eq_ignore_ascii_case("WP"))
    }

    fn by_rule(&self, message: &Message<'_>) -> Option<FilterResult> {
        match self.fbb_filters.iter().find(|rule| rule.matches(message))?.says() {
            FilterResult::Accept => None,
            said => Some(said),
        }
    }

    pub fn what_to_do(&self, message: &Message<'_>) -> FilterResult {
        if self.refuses(message) {
            return FilterResult::Reject;
        }
        if let Some(said) = self.by_rule(message) {
            return said;
        }
        if self.rejects(message) {
            return FilterResult::Reject;
        }
        if self.says_a_bad_word(message) || self.holds(message) {
            return FilterResult::Hold;
        }
        FilterResult::Accept
    }
}

pub fn msg_type_to_char(mt: crate::types::message::Type) -> char {
    use crate::types::message;
    match mt {
        message::Type::Personal => 'P',
        message::Type::Bulletin => 'B',
        message::Type::Traffic => 'T',
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> Message<'static> {
        Message {
            kind: 'P',
            from: "N7LEM",
            to: "W1AW",
            at: "W1AW.CT.USA.NA",
            bid: "1234_N7LEM",
            subject: "Hello",
            body: "Nothing to see",
            length: 14,
        }
    }

    fn rule(action: char, kind: char) -> FbbFilter {
        FbbFilter {
            action,
            msg_type: kind,
            from: String::new(),
            at: String::new(),
            to: String::new(),
            bid: String::new(),
            max_len: 0,
        }
    }

    #[test]
    fn a_pattern_matches_by_star_by_question_and_by_neither() {
        assert!(wildcard_match("HELLO", "hello"));
        assert!(!wildcard_match("HELLO", "WORLD"));
        assert!(wildcard_match("N7*", "N7LEM"));
        assert!(wildcard_match("*LEM", "N7LEM"));
        assert!(wildcard_match("*", "anything"));
        assert!(wildcard_match("N?LEM", "N7LEM"));
        assert!(!wildcard_match("N?LEM", "N77LEM"));
        assert!(wildcard_match("*@*.USA.*", "N7LEM@W1AW.USA.NA"));
        assert!(wildcard_match("", ""));
        assert!(!wildcard_match("", "N7LEM"));
    }

    #[test]
    fn a_message_a_reject_pattern_names_is_refused() {
        for (field, pattern) in
            [("from", "N7*"), ("to", "W1AW"), ("at", "*.USA.*"), ("bid", "1234*")]
        {
            let mut config = FilterConfig::default();
            match field {
                "from" => config.rej_from = vec![pattern.into()],
                "to" => config.rej_to = vec![pattern.into()],
                "at" => config.rej_at = vec![pattern.into()],
                _ => config.rej_bid = vec![pattern.into()],
            }
            assert_eq!(config.what_to_do(&message()), FilterResult::Reject, "{field}");
        }
        assert_eq!(FilterConfig::default().what_to_do(&message()), FilterResult::Accept);
    }

    #[test]
    fn a_message_a_hold_pattern_names_waits_for_the_sysop() {
        let config = FilterConfig { hold_from: vec!["N7LEM".into()], ..FilterConfig::default() };
        assert_eq!(config.what_to_do(&message()), FilterResult::Hold);
    }

    #[test]
    fn a_bad_word_in_the_subject_or_the_body_holds_the_message() {
        let config = FilterConfig { bad_words: vec!["SPAM".into()], ..FilterConfig::default() };
        let subject = Message { subject: "Cheap spam here", ..message() };
        assert_eq!(config.what_to_do(&subject), FilterResult::Hold);
        let body = Message { body: "buy SPAM now", ..message() };
        assert_eq!(config.what_to_do(&body), FilterResult::Hold);
        assert_eq!(config.what_to_do(&message()), FilterResult::Accept);
        let none = FilterConfig::default();
        assert_eq!(none.what_to_do(&subject), FilterResult::Accept);
    }

    #[test]
    fn the_first_rule_that_matches_decides_and_accepting_stops_the_rest() {
        let reject_all =
            FilterConfig { fbb_filters: vec![rule('R', '*')], ..FilterConfig::default() };
        assert_eq!(reject_all.what_to_do(&message()), FilterResult::Reject);

        let hold_bulletins =
            FilterConfig { fbb_filters: vec![rule('H', 'B')], ..FilterConfig::default() };
        assert_eq!(hold_bulletins.what_to_do(&message()), FilterResult::Accept);
        let bulletin = Message { kind: 'B', ..message() };
        assert_eq!(hold_bulletins.what_to_do(&bulletin), FilterResult::Hold);

        let accept_first = FilterConfig {
            fbb_filters: vec![FbbFilter { from: "N7LEM".into(), ..rule('A', '*') }, rule('R', '*')],
            rej_to: vec!["W1AW".into()],
            ..FilterConfig::default()
        };
        assert_eq!(
            accept_first.what_to_do(&message()),
            FilterResult::Reject,
            "accepting stops the rules, not the patterns"
        );
    }

    #[test]
    fn a_rule_that_names_a_length_is_for_messages_at_least_that_long() {
        let config = FilterConfig {
            fbb_filters: vec![FbbFilter { max_len: 1000, ..rule('R', '*') }],
            ..FilterConfig::default()
        };
        let small = Message { length: 999, ..message() };
        let exact = Message { length: 1000, ..message() };
        let large = Message { length: 5000, ..message() };
        assert_eq!(config.what_to_do(&small), FilterResult::Accept);
        assert_eq!(config.what_to_do(&exact), FilterResult::Reject);
        assert_eq!(config.what_to_do(&large), FilterResult::Reject);
    }

    #[test]
    fn a_rule_matches_only_where_every_field_it_names_matches() {
        let config = FilterConfig {
            fbb_filters: vec![FbbFilter {
                from: "VK*".into(),
                to: "W1AW".into(),
                ..rule('R', 'P')
            }],
            ..FilterConfig::default()
        };
        assert_eq!(config.what_to_do(&message()), FilterResult::Accept, "the from does not match");
        let theirs = Message { from: "VK2DOT", ..message() };
        assert_eq!(config.what_to_do(&theirs), FilterResult::Reject);
    }

    #[test]
    fn what_the_operator_refuses_outright_is_refused_before_any_rule() {
        let bulletins = FilterConfig { refuse_bulls: true, ..FilterConfig::default() };
        let bulletin = Message { kind: 'B', ..message() };
        assert_eq!(bulletins.what_to_do(&bulletin), FilterResult::Reject);
        assert_eq!(bulletins.what_to_do(&message()), FilterResult::Accept);
        let traffic = Message { kind: 'T', ..message() };
        assert_eq!(bulletins.what_to_do(&traffic), FilterResult::Accept);

        let wp = FilterConfig { filter_wp_bulls: true, ..FilterConfig::default() };
        let to_wp = Message { to: "WP", ..message() };
        assert_eq!(wp.what_to_do(&to_wp), FilterResult::Reject);
        assert_eq!(wp.what_to_do(&message()), FilterResult::Accept);

        let both = FilterConfig {
            refuse_bulls: true,
            fbb_filters: vec![rule('A', '*')],
            ..FilterConfig::default()
        };
        assert_eq!(
            both.what_to_do(&bulletin),
            FilterResult::Reject,
            "no rule saves what the operator refuses"
        );
    }

    #[test]
    fn a_message_with_no_bid_is_not_held_by_a_bid_pattern() {
        let config = FilterConfig {
            rej_bid: vec!["*".into()],
            hold_bid: vec!["*".into()],
            ..FilterConfig::default()
        };
        let without = Message { bid: "", ..message() };
        assert_eq!(config.what_to_do(&without), FilterResult::Accept);
    }

    #[test]
    fn a_message_type_has_the_letter_the_rules_name_it_by() {
        use crate::types::message;
        assert_eq!(msg_type_to_char(message::Type::Personal), 'P');
        assert_eq!(msg_type_to_char(message::Type::Bulletin), 'B');
        assert_eq!(msg_type_to_char(message::Type::Traffic), 'T');
    }
}
