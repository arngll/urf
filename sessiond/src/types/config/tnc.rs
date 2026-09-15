// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Where the protocol engine is.
//!
//! The engine serves the session interface on a gRPC endpoint, and
//! the operator writes it as a URI, `http://host:port`.  [`Address`]
//! is the parsed form: it names a scheme and a host, so attaching
//! cannot fail on it.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Error {
    #[error("{0}")]
    Malformed(String),
    #[error("expected http://host:port")]
    Incomplete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Address(http::Uri);

impl Address {
    pub fn parse(s: &str) -> Result<Self, Error> {
        let uri: http::Uri =
            s.trim().parse().map_err(|e: http::uri::InvalidUri| Error::Malformed(e.to_string()))?;
        if uri.scheme().is_none() || uri.authority().is_none() {
            return Err(Error::Incomplete);
        }
        Ok(Self(uri))
    }

    pub fn uri(&self) -> &http::Uri {
        &self.0
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.0.scheme_str(), self.0.authority()) {
            (Some(scheme), Some(authority)) => write!(f, "{scheme}://{authority}"),
            _ => write!(f, "{}", self.0),
        }
    }
}

impl TryFrom<String> for Address {
    type Error = Error;

    fn try_from(s: String) -> Result<Self, Error> {
        Self::parse(&s)
    }
}

impl From<Address> for String {
    fn from(address: Address) -> Self {
        address.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_names_a_scheme_and_a_host() {
        let address = Address::parse(" http://127.0.0.1:50052 ").unwrap();
        assert_eq!(address.to_string(), "http://127.0.0.1:50052");
        assert_eq!(address.uri().port_u16(), Some(50052));
        assert_eq!(Address::parse("http://engine:1/").unwrap().to_string(), "http://engine:1");
    }

    #[test]
    fn what_is_not_an_endpoint_is_refused_and_says_why() {
        assert_eq!(
            Address::parse("not an endpoint").unwrap_err(),
            Error::Malformed("invalid uri character".to_owned())
        );
        assert_eq!(Address::parse("127.0.0.1:50052").unwrap_err(), Error::Incomplete);
        assert_eq!(Address::parse("/sessions").unwrap_err(), Error::Incomplete);
        assert_eq!(Address::parse("").unwrap_err(), Error::Malformed("empty string".to_owned()));
    }

    #[test]
    fn an_address_round_trips_through_serde_as_the_operator_wrote_it() {
        let address = Address::parse("http://127.0.0.1:50052").unwrap();
        let json = serde_json::to_string(&address).unwrap();
        assert_eq!(json, "\"http://127.0.0.1:50052\"");
        assert_eq!(serde_json::from_str::<Address>(&json).unwrap(), address);
        assert!(serde_json::from_str::<Address>("\"nope\"").is_err());
    }
}
