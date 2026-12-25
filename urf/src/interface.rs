// SPDX-License-Identifier: ISC

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(String);

const NAME_OCTETS: usize = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("expected a name of 1 to {NAME_OCTETS} octets, with no '/', ':' or space, and not . or ..")]
pub struct NameError;

impl Name {
    pub fn parse(text: &str) -> Result<Self, NameError> {
        let fits = (1..=NAME_OCTETS).contains(&text.len());
        let plain = !text.chars().any(|c| matches!(c, '/' | ':') || c.is_whitespace());
        let dots = matches!(text, "." | "..");
        if fits && plain && !dots { Ok(Self(text.to_owned())) } else { Err(NameError) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn an_interface_name_is_one_to_fifteen_octets() {
        assert_eq!(Name::parse("ax0123456789abc").unwrap().as_str(), "ax0123456789abc");
        assert_eq!(Name::parse("ax0123456789abcd"), Err(NameError));
        assert_eq!(Name::parse(""), Err(NameError));
    }

    #[test]
    fn an_interface_name_is_one_the_kernel_would_take() {
        for refused in ["ax/0", "ax:0", "ax 0", "ax\t0", ".", ".."] {
            assert_eq!(Name::parse(refused), Err(NameError), "{refused:?}");
        }
        assert_eq!(Name::parse("ax.0").unwrap().to_string(), "ax.0");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_name_of_the_kernels_characters_reads_back_as_written(text in "[a-z][a-z0-9.@_-]{0,14}") {
            prop_assert_eq!(Name::parse(&text).unwrap().to_string(), text);
        }

        #[test]
        fn any_text_is_refused_or_is_a_name_written_as_it(text in ".{0,20}") {
            if let Ok(name) = Name::parse(&text) {
                prop_assert_eq!(name.as_str(), text);
            }
        }
    }
}
