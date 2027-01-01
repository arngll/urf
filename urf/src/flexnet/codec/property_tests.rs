// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::{Announcement, Entry, Message, Routes};
use crate::codec::strategy;
use crate::flexnet::Rules;

const FULL: usize = 202;

fn octets(entries: &[Entry]) -> usize {
    let digit = 1;
    let entries: usize = entries
        .iter()
        .map(|entry| match entry.announcement {
            Announcement::Withdrawal => 10,
            Announcement::Cost(cost) => 9 + cost.to_string().len(),
        })
        .sum();
    digit + entries
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_message_reads_back(message in strategy::flexnet_message()) {
        prop_assert_eq!(Message::parse(&message.encode()), Ok(message));
    }

    #[test]
    fn any_octets_read_or_are_refused(octets in prop::collection::vec(any::<u8>(), 0..300)) {
        if let Ok(message) = Message::parse(&octets) {
            prop_assert_eq!(Message::parse(&message.encode()), Ok(message));
        }
    }

    #[test]
    fn any_text_like_a_message_reads_or_is_refused(
        text in "[0-4]([A-Z0-9 ]{6}[/-@]{2}[0-9]{0,11} ?){0,4}[ -?]{0,6}\r?",
    ) {
        if let Ok(message) = Message::parse(text.as_bytes()) {
            prop_assert_eq!(Message::parse(&message.encode()), Ok(message));
        }
    }

    #[test]
    fn whatever_can_be_read_can_be_read_under_relaxed_rules(
        message in strategy::flexnet_message(),
        octets in prop::collection::vec(any::<u8>(), 0..300),
    ) {
        prop_assert!(Message::parse_under(Rules::Relaxed, &message.encode()).is_ok());
        let is_read = Message::parse(&octets).is_ok();
        prop_assert!(!is_read || Message::parse_under(Rules::Relaxed, &octets).is_ok());
    }

    #[test]
    fn any_octets_read_under_relaxed_rules_or_are_refused(
        octets in prop::collection::vec(any::<u8>(), 0..300),
    ) {
        if let Ok(message) = Message::parse_under(Rules::Relaxed, &octets) {
            let again = Message::parse_under(Rules::Relaxed, &message.encode());
            prop_assert_eq!(again, Ok(message));
        }
    }

    #[test]
    fn any_text_like_a_message_reads_under_relaxed_rules_or_is_refused(
        text in "[0-4]([A-Z0-9 ]{6}[/-@]{2}[0-9]{0,11} ?){0,4}[ -?]{0,6}\r?",
    ) {
        if let Ok(message) = Message::parse_under(Rules::Relaxed, text.as_bytes()) {
            let again = Message::parse_under(Rules::Relaxed, &message.encode());
            prop_assert_eq!(again, Ok(message));
        }
    }

    #[test]
    fn packing_keeps_every_entry_in_order_and_ends_with_the_suffix(
        entries in prop::collection::vec(strategy::route_entry(), 0..100),
        suffix in prop::option::of(strategy::suffix()),
    ) {
        let messages = Routes::pack(entries.clone(), suffix);
        let sent: Vec<Entry> =
            messages.iter().flat_map(|message| message.entries().iter().copied()).collect();
        prop_assert_eq!(&sent, &entries);

        let Some((last, earlier)) = messages.split_last() else {
            prop_assert!(entries.is_empty() && suffix.is_none());
            return Ok(());
        };
        prop_assert_eq!(last.suffix(), suffix);
        prop_assert!(earlier.iter().all(|message| message.suffix().is_none()));
    }

    #[test]
    fn a_message_is_followed_by_another_once_it_has_passed_202_octets_and_no_sooner(
        entries in prop::collection::vec(strategy::route_entry(), 1..100),
    ) {
        let messages = Routes::pack(entries, None);
        for message in &messages {
            let (_, before) = message.entries().split_last().expect("a message has an entry");
            prop_assert!(octets(before) <= FULL);
        }
        for message in &messages[..messages.len() - 1] {
            prop_assert!(octets(message.entries()) > FULL);
        }
    }
}
