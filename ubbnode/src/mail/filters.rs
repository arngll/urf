// SPDX-License-Identifier: ISC

//! What a message must pass before it is kept: the operator's filters.
//!
//! Design: [mail-filters](/docs/sessiond/design/mail-filters.md)

use wildmatch::WildMatch;

use urf::types::config::FbbFilterConfig;

use urf::types::config::FilterResult;

use urf::types::config::MailFilterConfig;
use urf::types::message;
use urf::types::station;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Message<'a> {
    pub kind: message::Type,
    pub from: &'a str,
    pub to: &'a str,
    pub at: &'a str,
    pub bid: Option<&'a message::Bid>,
    pub subject: &'a str,
    pub body: &'a str,
    pub length: usize,
}

/// A forwarding filter rule, as the mail engine applies it.  A trait
/// because the rule is configuration, defined in `urf`.
trait Rule {
    fn matches(&self, message: &Message<'_>) -> bool;
}

impl Rule for FbbFilterConfig {
    fn matches(&self, message: &Message<'_>) -> bool {
        let named = |pattern: &Option<String>, text: &str| {
            pattern.as_ref().is_none_or(|pattern| wildcard_match(pattern, text))
        };
        self.msg_type.is_none_or(|kind| kind == message.kind)
            && named(&self.from, message.from)
            && named(&self.to, message.to)
            && named(&self.at, message.at)
            && self
                .bid
                .as_ref()
                .is_none_or(|pattern| message.bid.is_some_and(|bid| wildcard_match(pattern, bid)))
            && self.min_len.is_none_or(|least| message.length >= least)
    }
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    WildMatch::new(&pattern.to_ascii_uppercase()).matches(&text.to_ascii_uppercase())
}

fn any(patterns: &[String], text: &str) -> bool {
    patterns.iter().any(|pattern| wildcard_match(pattern, text))
}

/// What the station's mail filters say to do with a message.  A trait
/// because the filters are configuration, defined in `urf`.
pub(crate) trait Filter {
    fn rejects(&self, message: &Message<'_>) -> bool;
    fn holds(&self, message: &Message<'_>) -> bool;
    fn says_a_bad_word(&self, message: &Message<'_>) -> bool;
    fn refuses(&self, message: &Message<'_>) -> bool;
    fn by_rule(&self, message: &Message<'_>) -> Option<FilterResult>;
    fn what_to_do(&self, message: &Message<'_>) -> FilterResult;
}

impl Filter for MailFilterConfig {
    fn rejects(&self, message: &Message<'_>) -> bool {
        any(&self.rej_from, message.from)
            || any(&self.rej_to, message.to)
            || any(&self.rej_at, message.at)
            || message.bid.is_some_and(|bid| any(&self.rej_bid, bid))
    }

    fn holds(&self, message: &Message<'_>) -> bool {
        any(&self.hold_from, message.from)
            || any(&self.hold_to, message.to)
            || any(&self.hold_at, message.at)
            || message.bid.is_some_and(|bid| any(&self.hold_bid, bid))
    }

    fn says_a_bad_word(&self, message: &Message<'_>) -> bool {
        let said = format!("{} {}", message.subject, message.body).to_ascii_uppercase();
        self.bad_words.iter().any(|word| said.contains(&word.to_ascii_uppercase()))
    }

    fn refuses(&self, message: &Message<'_>) -> bool {
        (self.refuse_bulls && message.kind == message::Type::Bulletin)
            || (self.filter_wp_bulls && message.to.eq_ignore_ascii_case("WP"))
            || (!self.dont_check_from_call && station::Callsign::new(message.from).is_err())
    }

    fn by_rule(&self, message: &Message<'_>) -> Option<FilterResult> {
        match self.fbb_filters.iter().find(|rule| rule.matches(message))?.action {
            FilterResult::Accept => None,
            said => Some(said),
        }
    }

    fn what_to_do(&self, message: &Message<'_>) -> FilterResult {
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

#[cfg(test)]
mod tests {
    use super::*;
    use message::Type::{Bulletin, Personal, Traffic};
    use std::sync::LazyLock;

    static BID: LazyLock<message::Bid> = LazyLock::new(|| message::Bid::new("1234_N7LEM").unwrap());

    fn message() -> Message<'static> {
        Message {
            kind: Personal,
            from: "N7LEM",
            to: "W1AW",
            at: "W1AW.CT.USA.NA",
            bid: Some(&BID),
            subject: "Hello",
            body: "Nothing to see",
            length: 14,
        }
    }

    fn rule(action: FilterResult, kind: Option<message::Type>) -> FbbFilterConfig {
        FbbFilterConfig { action, msg_type: kind, ..FbbFilterConfig::default() }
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
            let mut config = MailFilterConfig::default();
            match field {
                "from" => config.rej_from = vec![pattern.into()],
                "to" => config.rej_to = vec![pattern.into()],
                "at" => config.rej_at = vec![pattern.into()],
                _ => config.rej_bid = vec![pattern.into()],
            }
            assert_eq!(config.what_to_do(&message()), FilterResult::Reject, "{field}");
        }
        assert_eq!(MailFilterConfig::default().what_to_do(&message()), FilterResult::Accept);
    }

    #[test]
    fn a_sender_that_is_not_a_callsign_is_refused_unless_the_operator_says_not_to_check() {
        let checking = MailFilterConfig::default();
        for from in ["N7LEM@W1AW", "", "JOHN.DOE", "TOOLONGCALL"] {
            let from: message::Sender = from.into();
            let message = Message { from: &from, ..message() };
            assert_eq!(checking.what_to_do(&message), FilterResult::Reject, "{from:?}");
        }
        assert_eq!(
            checking.what_to_do(&Message { from: "SYSOP", ..message() }),
            FilterResult::Accept
        );
        let not_checking =
            MailFilterConfig { dont_check_from_call: true, ..MailFilterConfig::default() };
        let message = Message { from: "JOHN.DOE", ..message() };
        assert_eq!(not_checking.what_to_do(&message), FilterResult::Accept);
    }

    #[test]
    fn a_message_a_hold_pattern_names_waits_for_the_sysop() {
        let config =
            MailFilterConfig { hold_from: vec!["N7LEM".into()], ..MailFilterConfig::default() };
        assert_eq!(config.what_to_do(&message()), FilterResult::Hold);
    }

    #[test]
    fn a_bad_word_in_the_subject_or_the_body_holds_the_message() {
        let config =
            MailFilterConfig { bad_words: vec!["SPAM".into()], ..MailFilterConfig::default() };
        let subject = Message { subject: "Cheap spam here", ..message() };
        assert_eq!(config.what_to_do(&subject), FilterResult::Hold);
        let body = Message { body: "buy SPAM now", ..message() };
        assert_eq!(config.what_to_do(&body), FilterResult::Hold);
        assert_eq!(config.what_to_do(&message()), FilterResult::Accept);
        let none = MailFilterConfig::default();
        assert_eq!(none.what_to_do(&subject), FilterResult::Accept);
    }

    #[test]
    fn the_first_rule_that_matches_decides_and_accepting_stops_the_rest() {
        let reject_all = MailFilterConfig {
            fbb_filters: vec![rule(FilterResult::Reject, None)],
            ..MailFilterConfig::default()
        };
        assert_eq!(reject_all.what_to_do(&message()), FilterResult::Reject);

        let hold_bulletins = MailFilterConfig {
            fbb_filters: vec![rule(FilterResult::Hold, Some(Bulletin))],
            ..MailFilterConfig::default()
        };
        assert_eq!(hold_bulletins.what_to_do(&message()), FilterResult::Accept);
        let bulletin = Message { kind: Bulletin, ..message() };
        assert_eq!(hold_bulletins.what_to_do(&bulletin), FilterResult::Hold);

        let accept_first = MailFilterConfig {
            fbb_filters: vec![
                FbbFilterConfig { from: Some("N7LEM".into()), ..rule(FilterResult::Accept, None) },
                rule(FilterResult::Reject, None),
            ],
            rej_to: vec!["W1AW".into()],
            ..MailFilterConfig::default()
        };
        assert_eq!(
            accept_first.what_to_do(&message()),
            FilterResult::Reject,
            "accepting stops the rules, not the patterns"
        );
    }

    #[test]
    fn a_rule_that_names_a_length_is_for_messages_at_least_that_long() {
        let config = MailFilterConfig {
            fbb_filters: vec![FbbFilterConfig {
                min_len: Some(1000),
                ..rule(FilterResult::Reject, None)
            }],
            ..MailFilterConfig::default()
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
        let config = MailFilterConfig {
            fbb_filters: vec![FbbFilterConfig {
                from: Some("VK*".into()),
                to: Some("W1AW".into()),
                ..rule(FilterResult::Reject, Some(Personal))
            }],
            ..MailFilterConfig::default()
        };
        assert_eq!(config.what_to_do(&message()), FilterResult::Accept, "the from does not match");
        let theirs = Message { from: "VK2DOT", ..message() };
        assert_eq!(config.what_to_do(&theirs), FilterResult::Reject);
    }

    #[test]
    fn what_the_operator_refuses_outright_is_refused_before_any_rule() {
        let bulletins = MailFilterConfig { refuse_bulls: true, ..MailFilterConfig::default() };
        let bulletin = Message { kind: Bulletin, ..message() };
        assert_eq!(bulletins.what_to_do(&bulletin), FilterResult::Reject);
        assert_eq!(bulletins.what_to_do(&message()), FilterResult::Accept);
        let traffic = Message { kind: Traffic, ..message() };
        assert_eq!(bulletins.what_to_do(&traffic), FilterResult::Accept);

        let wp = MailFilterConfig { filter_wp_bulls: true, ..MailFilterConfig::default() };
        let to_wp = Message { to: "WP", ..message() };
        assert_eq!(wp.what_to_do(&to_wp), FilterResult::Reject);
        assert_eq!(wp.what_to_do(&message()), FilterResult::Accept);

        let both = MailFilterConfig {
            refuse_bulls: true,
            fbb_filters: vec![rule(FilterResult::Accept, None)],
            ..MailFilterConfig::default()
        };
        assert_eq!(
            both.what_to_do(&bulletin),
            FilterResult::Reject,
            "no rule saves what the operator refuses"
        );
    }

    #[test]
    fn a_message_with_no_bid_is_not_held_by_a_bid_pattern() {
        let config = MailFilterConfig {
            rej_bid: vec!["*".into()],
            hold_bid: vec!["*".into()],
            ..MailFilterConfig::default()
        };
        let without = Message { bid: None, ..message() };
        assert_eq!(config.what_to_do(&without), FilterResult::Accept);
    }

    #[test]
    fn a_rule_naming_a_bid_does_not_match_a_message_without_one() {
        let config = MailFilterConfig {
            fbb_filters: vec![FbbFilterConfig {
                bid: Some("*".into()),
                ..rule(FilterResult::Reject, None)
            }],
            ..MailFilterConfig::default()
        };
        let without = Message { bid: None, ..message() };
        assert_eq!(config.what_to_do(&without), FilterResult::Accept);
        assert_eq!(config.what_to_do(&message()), FilterResult::Reject);
    }
}
