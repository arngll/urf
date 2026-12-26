// SPDX-License-Identifier: ISC

//! Design: [email-address](/docs/stationd/design/email-address.md)

use std::fmt;

use winnow::combinator::preceded;
use winnow::error::{ContextError, ParseError};
use winnow::prelude::*;
use winnow::token::take_while;

use crate::message::breaks_a_word;

#[derive(Debug, Clone)]
pub struct Address {
    local: String,
    domain: String,
}

impl Address {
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
#[error("\"{0}\" is not an email address")]
pub struct NotAnAddress(String);

impl std::str::FromStr for Address {
    type Err = NotAnAddress;

    fn from_str(text: &str) -> Result<Self, NotAnAddress> {
        let part =
            || take_while::<_, &str, ContextError>(1.., |c: char| c != '@' && !breaks_a_word(c));
        let (local, domain) = (part(), preceded('@', part()))
            .parse(text)
            .map_err(|_: ParseError<&str, ContextError>| NotAnAddress(text.to_owned()))?;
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
        ] {
            assert_eq!(text.parse::<Address>(), Err(NotAnAddress(text.to_owned())), "{text:?}");
        }
    }
}
