// SPDX-License-Identifier: ISC

//! What a message must pass before it is kept: the operator's filters.
//!
//! Design: [mail-filters](/docs/messagesd/design/mail-filters.md)

use bstr::{BStr, ByteSlice};
use wildmatch::WildMatch;

use urf::station;
use urf_config::FbbFilterConfig;
use urf_config::FilterResult;
use urf_config::MailFilterConfig;
use urf_config::MailPatterns;
use urf_mail::{message, octets};

#[derive(Debug, Clone, Copy)]
pub struct Message<'a> {
    pub kind: message::Type,
    pub from: &'a message::Originator,
    pub to: &'a BStr,
    pub at: &'a BStr,
    pub bid: Option<&'a message::Bid>,
    pub subject: &'a BStr,
    pub body: &'a BStr,
    pub length: usize,
}

impl Message<'_> {
    fn matches(&self, patterns: &MailPatterns) -> bool {
        any(&patterns.from, &self.from.to_bstring())
            || any(&patterns.to, self.to)
            || any(&patterns.at, self.at)
            || self.bid.is_some_and(|bid| any(&patterns.bid, bid))
    }
}

fn matches(rule: &FbbFilterConfig, message: &Message<'_>) -> bool {
    let named = |pattern: &Option<String>, text: &[u8]| {
        pattern.as_ref().is_none_or(|pattern| wildcard_match(pattern, text))
    };
    rule.msg_type.is_none_or(|kind| kind == message.kind)
        && named(&rule.from, &message.from.to_bstring())
        && named(&rule.to, message.to)
        && named(&rule.at, message.at)
        && rule.bid.as_ref().is_none_or(|pattern| {
            message.bid.is_some_and(|bid| wildcard_match(pattern, bid.as_bstr()))
        })
        && rule.min_len.is_none_or(|least| message.length >= least)
}

fn wildcard_match(pattern: &str, text: impl AsRef<[u8]>) -> bool {
    WildMatch::new(&pattern.to_ascii_uppercase())
        .matches(&octets::lossy(text.as_ref()).to_ascii_uppercase())
}

fn any(patterns: &[String], text: &[u8]) -> bool {
    patterns.iter().any(|pattern| wildcard_match(pattern, text))
}

fn says_a_bad_word(filters: &MailFilterConfig, message: &Message<'_>) -> bool {
    let said = bstr::concat([message.subject, " ".into(), message.body]).to_ascii_uppercase();
    filters.bad_words.iter().any(|word| said.contains_str(word.to_ascii_uppercase()))
}

fn refuses(filters: &MailFilterConfig, message: &Message<'_>) -> bool {
    (filters.refuse_bulls && message.kind == message::Type::Bulletin)
        || (filters.filter_wp_bulls && message.to.eq_ignore_ascii_case(b"WP"))
        || (!filters.dont_check_from_call && names_no_callsign(message.from))
}

fn names_no_callsign(from: &message::Originator) -> bool {
    match from {
        message::Originator::Station(sender) => {
            octets::parse::<station::Callsign>(sender).is_none()
        }
        message::Originator::Email(_) => false,
    }
}

fn by_rule(filters: &MailFilterConfig, message: &Message<'_>) -> Option<FilterResult> {
    match filters.fbb_filters.iter().find(|rule| matches(rule, message))?.action {
        FilterResult::Accept => None,
        said => Some(said),
    }
}

pub fn what_to_do(filters: &MailFilterConfig, message: &Message<'_>) -> FilterResult {
    if refuses(filters, message) {
        return FilterResult::Reject;
    }
    if let Some(said) = by_rule(filters, message) {
        return said;
    }
    if message.matches(&filters.reject) {
        return FilterResult::Reject;
    }
    if says_a_bad_word(filters, message) || message.matches(&filters.hold) {
        return FilterResult::Hold;
    }
    FilterResult::Accept
}

#[cfg(test)]
mod tests {
    use super::*;
    use message::Type::{Bulletin, Personal, Traffic};
    use std::sync::LazyLock;
    use urf_mail::message::testing::originator;

    static BID: LazyLock<message::Bid> = LazyLock::new(|| message::Bid::new("1234_N7LEM").unwrap());
    static N7LEM: LazyLock<message::Originator> = LazyLock::new(|| originator("N7LEM"));

    fn message() -> Message<'static> {
        Message {
            kind: Personal,
            from: &N7LEM,
            to: "W1AW".into(),
            at: "W1AW.CT.USA.NA".into(),
            bid: Some(&BID),
            subject: "Hello".into(),
            body: "Nothing to see".into(),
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
                "from" => config.reject.from = vec![pattern.into()],
                "to" => config.reject.to = vec![pattern.into()],
                "at" => config.reject.at = vec![pattern.into()],
                _ => config.reject.bid = vec![pattern.into()],
            }
            assert_eq!(what_to_do(&config, &message()), FilterResult::Reject, "{field}");
        }
        assert_eq!(what_to_do(&MailFilterConfig::default(), &message()), FilterResult::Accept);
    }

    #[test]
    fn a_sender_that_is_not_a_callsign_is_refused_unless_the_operator_says_not_to_check() {
        let checking = MailFilterConfig::default();
        for from in ["N7LEM@W1AW", "JOHN.DOE", "TOOLONGCALL"] {
            let from = originator(from);
            let message = Message { from: &from, ..message() };
            assert_eq!(what_to_do(&checking, &message), FilterResult::Reject, "{from:?}");
        }
        let sysop = originator("SYSOP");
        assert_eq!(
            what_to_do(&checking, &Message { from: &sysop, ..message() }),
            FilterResult::Accept
        );
        let not_checking =
            MailFilterConfig { dont_check_from_call: true, ..MailFilterConfig::default() };
        let john = originator("JOHN.DOE");
        let message = Message { from: &john, ..message() };
        assert_eq!(what_to_do(&not_checking, &message), FilterResult::Accept);
    }

    #[test]
    fn a_sender_that_is_an_email_address_has_no_callsign_to_check_and_matches_as_it_is_written() {
        let from = originator("SMTP:John.Doe@Example.com");
        let message = Message { from: &from, ..message() };
        assert_eq!(what_to_do(&MailFilterConfig::default(), &message), FilterResult::Accept);
        let refusing = MailFilterConfig {
            reject: MailPatterns { from: vec!["SMTP:*@example.com".into()], ..Default::default() },
            ..MailFilterConfig::default()
        };
        assert_eq!(what_to_do(&refusing, &message), FilterResult::Reject);
    }

    #[test]
    fn a_message_a_hold_pattern_names_waits_for_the_sysop() {
        let config = MailFilterConfig {
            hold: MailPatterns { from: vec!["N7LEM".into()], ..Default::default() },
            ..MailFilterConfig::default()
        };
        assert_eq!(what_to_do(&config, &message()), FilterResult::Hold);
    }

    #[test]
    fn a_bad_word_in_the_subject_or_the_body_holds_the_message() {
        let config =
            MailFilterConfig { bad_words: vec!["SPAM".into()], ..MailFilterConfig::default() };
        let subject = Message { subject: "Cheap spam here".into(), ..message() };
        assert_eq!(what_to_do(&config, &subject), FilterResult::Hold);
        let body = Message { body: "buy SPAM now".into(), ..message() };
        assert_eq!(what_to_do(&config, &body), FilterResult::Hold);
        assert_eq!(what_to_do(&config, &message()), FilterResult::Accept);
        let none = MailFilterConfig::default();
        assert_eq!(what_to_do(&none, &subject), FilterResult::Accept);
    }

    #[test]
    fn the_first_rule_that_matches_decides_and_accepting_stops_the_rest() {
        let reject_all = MailFilterConfig {
            fbb_filters: vec![rule(FilterResult::Reject, None)],
            ..MailFilterConfig::default()
        };
        assert_eq!(what_to_do(&reject_all, &message()), FilterResult::Reject);

        let hold_bulletins = MailFilterConfig {
            fbb_filters: vec![rule(FilterResult::Hold, Some(Bulletin))],
            ..MailFilterConfig::default()
        };
        assert_eq!(what_to_do(&hold_bulletins, &message()), FilterResult::Accept);
        let bulletin = Message { kind: Bulletin, ..message() };
        assert_eq!(what_to_do(&hold_bulletins, &bulletin), FilterResult::Hold);

        let accept_first = MailFilterConfig {
            fbb_filters: vec![
                FbbFilterConfig { from: Some("N7LEM".into()), ..rule(FilterResult::Accept, None) },
                rule(FilterResult::Reject, None),
            ],
            reject: MailPatterns { to: vec!["W1AW".into()], ..Default::default() },
            ..MailFilterConfig::default()
        };
        assert_eq!(
            what_to_do(&accept_first, &message()),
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
        assert_eq!(what_to_do(&config, &small), FilterResult::Accept);
        assert_eq!(what_to_do(&config, &exact), FilterResult::Reject);
        assert_eq!(what_to_do(&config, &large), FilterResult::Reject);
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
        assert_eq!(
            what_to_do(&config, &message()),
            FilterResult::Accept,
            "the from does not match"
        );
        let vk2dot = originator("VK2DOT");
        let theirs = Message { from: &vk2dot, ..message() };
        assert_eq!(what_to_do(&config, &theirs), FilterResult::Reject);
    }

    #[test]
    fn what_the_operator_refuses_outright_is_refused_before_any_rule() {
        let bulletins = MailFilterConfig { refuse_bulls: true, ..MailFilterConfig::default() };
        let bulletin = Message { kind: Bulletin, ..message() };
        assert_eq!(what_to_do(&bulletins, &bulletin), FilterResult::Reject);
        assert_eq!(what_to_do(&bulletins, &message()), FilterResult::Accept);
        let traffic = Message { kind: Traffic, ..message() };
        assert_eq!(what_to_do(&bulletins, &traffic), FilterResult::Accept);

        let wp = MailFilterConfig { filter_wp_bulls: true, ..MailFilterConfig::default() };
        let to_wp = Message { to: "WP".into(), ..message() };
        assert_eq!(what_to_do(&wp, &to_wp), FilterResult::Reject);
        assert_eq!(what_to_do(&wp, &message()), FilterResult::Accept);

        let both = MailFilterConfig {
            refuse_bulls: true,
            fbb_filters: vec![rule(FilterResult::Accept, None)],
            ..MailFilterConfig::default()
        };
        assert_eq!(
            what_to_do(&both, &bulletin),
            FilterResult::Reject,
            "no rule saves what the operator refuses"
        );
    }

    #[test]
    fn a_message_with_no_bid_is_not_held_by_a_bid_pattern() {
        let config = MailFilterConfig {
            reject: MailPatterns { bid: vec!["*".into()], ..Default::default() },
            hold: MailPatterns { bid: vec!["*".into()], ..Default::default() },
            ..MailFilterConfig::default()
        };
        let without = Message { bid: None, ..message() };
        assert_eq!(what_to_do(&config, &without), FilterResult::Accept);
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
        assert_eq!(what_to_do(&config, &without), FilterResult::Accept);
        assert_eq!(what_to_do(&config, &message()), FilterResult::Reject);
    }
}
