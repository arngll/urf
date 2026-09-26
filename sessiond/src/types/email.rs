// SPDX-License-Identifier: MIT

//! Design: [email-address](/docs/design/email-address.md)

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    local: String,
    domain: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("\"{0}\" is not an email address")]
pub struct NotAnAddress(String);

impl std::str::FromStr for Address {
    type Err = NotAnAddress;

    fn from_str(text: &str) -> Result<Self, NotAnAddress> {
        Err(NotAnAddress(text.to_owned()))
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
    #[ignore = "usrv-6so.187.121"]
    fn an_address_keeps_the_case_it_was_written_in() {
        assert_eq!(address("John.Doe@Example.COM").to_string(), "John.Doe@Example.COM");
    }

    #[test]
    #[ignore = "usrv-6so.187.121"]
    fn the_domain_answers_to_any_case_and_the_local_part_does_not() {
        assert_eq!(address("a@EXAMPLE.com"), address("a@example.COM"));
        assert_ne!(address("A@x"), address("a@x"));
    }

    #[test]
    #[ignore = "usrv-6so.187.121"]
    fn an_address_is_a_local_part_and_a_domain() {
        for text in ["", "nobody", "@x", "a@", "a b@x", "a@b@c"] {
            assert_eq!(text.parse::<Address>(), Err(NotAnAddress(text.to_owned())), "{text:?}");
        }
    }
}
