// SPDX-License-Identifier: ISC

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Https,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0} is neither HTTP (1) nor HTTPS (2)")]
pub struct NotAScheme(u64);

impl Scheme {
    pub fn number(self) -> u64 {
        match self {
            Self::Http => 1,
            Self::Https => 2,
        }
    }
}

impl TryFrom<u64> for Scheme {
    type Error = NotAScheme;

    fn try_from(number: u64) -> Result<Self, NotAScheme> {
        [Self::Http, Self::Https]
            .into_iter()
            .find(|scheme| scheme.number() == number)
            .ok_or(NotAScheme(number))
    }
}

impl fmt::Display for Scheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Http => "HTTP",
            Self::Https => "HTTPS",
        })
    }
}

#[cfg(test)]
mod tests;
