// SPDX-License-Identifier: ISC

//! Design: [email-address](/docs/stationd/design/email-address.md)

use std::fmt;

use bstr::BString;
use winnow::combinator::preceded;
use winnow::error::{ContextError, ParseError};
use winnow::prelude::*;
use winnow::token::take_while;

use crate::octets;

#[derive(Debug, Clone)]
pub struct Address {
    local: String,
    domain: String,
}

impl Address {
    pub fn parse(text: &[u8]) -> Result<Self, NotAnAddress> {
        octets::parse(text).ok_or_else(|| NotAnAddress(text.into()))
    }

    pub fn local(&self) -> &str {
        &self.local
    }

    pub fn domain(&self) -> &str {
        &self.domain
    }
}

impl PartialEq for Address {
    fn eq(&self, other: &Self) -> bool {
        self.local == other.local && self.domain.eq_ignore_ascii_case(&other.domain)
    }
}

impl Eq for Address {}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not an email address")]
pub struct NotAnAddress(BString);

impl std::str::FromStr for Address {
    type Err = NotAnAddress;

    fn from_str(text: &str) -> Result<Self, NotAnAddress> {
        let part =
            || take_while::<_, &str, ContextError>(1.., |c: char| c != '@' && c.is_ascii_graphic());
        let (local, domain) = (part(), preceded('@', part()))
            .parse(text)
            .map_err(|_: ParseError<&str, ContextError>| NotAnAddress(text.into()))?;
        Ok(Self { local: local.to_owned(), domain: domain.to_owned() })
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.local, self.domain)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn address(text: &str) -> Address {
        text.parse().unwrap()
    }

    #[test]
    fn an_address_keeps_the_case_it_was_written_in() {
        assert_eq!(address("John.Doe@Example.COM").to_string(), "John.Doe@Example.COM");
    }

    #[test]
    fn an_address_is_its_local_part_at_its_domain() {
        let address = address("John.Doe@Example.COM");
        assert_eq!((address.local(), address.domain()), ("John.Doe", "Example.COM"));
    }

    #[test]
    fn the_domain_answers_to_any_case_and_the_local_part_does_not() {
        assert_eq!(address("a@EXAMPLE.com"), address("a@example.COM"));
        assert_ne!(address("A@x"), address("a@x"));
    }

    #[test]
    fn an_address_is_a_local_part_and_a_domain() {
        for text in [
            "",
            "nobody",
            "@x",
            "a@",
            "a b@x",
            "a@b@c",
            "a\0@x",
            "a\u{1b}@x",
            "a@x\u{7}",
            "a@x\u{7f}y",
            "jos\u{e9}@x",
        ] {
            assert_eq!(text.parse::<Address>(), Err(NotAnAddress(text.into())), "{text:?}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn an_address_reads_back_as_it_is_written(
            local in "[!-?A-~]{1,12}",
            domain in "[!-?A-~]{1,12}",
        ) {
            let written = format!("{local}@{domain}");
            let read = Address::parse(written.as_bytes()).unwrap();
            prop_assert_eq!((read.local(), read.domain()), (&*local, &*domain));
            prop_assert_eq!(read.to_string(), written);
        }

        #[test]
        fn any_octets_are_an_address_or_are_refused(
            text in prop_oneof![
                prop::collection::vec(any::<u8>(), 0..12),
                prop::collection::vec(prop_oneof![0x3eu8..0x43, 0x20u8..0x22, 0x7eu8..0x81], 0..6),
            ],
        ) {
            let parts: Vec<&[u8]> = text.split(|octet| *octet == b'@').collect();
            let is_an_address = parts.len() == 2
                && parts.iter().all(|part| {
                    !part.is_empty() && part.iter().all(|octet| matches!(octet, 0x21..=0x7e))
                });
            prop_assert_eq!(Address::parse(&text).is_ok(), is_an_address);
        }
    }
}
