// SPDX-License-Identifier: ISC

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config;

impl Config {
    pub(crate) fn parse(_input: &str) -> Result<Self, urf::kdl::Error> {
        Ok(Self)
    }
}

#[cfg(test)]
mod tests;
