// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Where the protocol engine is.
//!
//! The engine serves the session interface on a gRPC endpoint, and
//! the operator writes it as a URI, `http://host:port`, or as a Unix
//! domain socket, `unix:/path`.  [`Address`] is the parsed form: a
//! URI names a scheme and a host, so attaching cannot fail on it.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Error {
    #[error("{0}")]
    Malformed(String),
    #[error("expected http://host:port or unix:/path")]
    Incomplete,
}

/// Where the engine serves the session interface: a URL to dial over
/// TCP, or a Unix domain socket on this host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Address {
    Tcp(http::Uri),
    Unix(std::path::PathBuf),
}

impl Address {
    pub fn parse(s: &str) -> Result<Self, Error> {
        let s = s.trim();
        if let Some(path) = s.strip_prefix("unix:") {
            if path.is_empty() {
                return Err(Error::Incomplete);
            }
            return Ok(Self::Unix(path.into()));
        }
        let uri: http::Uri =
            s.parse().map_err(|e: http::uri::InvalidUri| Error::Malformed(e.to_string()))?;
        if uri.scheme().is_none() || uri.authority().is_none() {
            return Err(Error::Incomplete);
        }
        Ok(Self::Tcp(uri))
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tcp(uri) => match (uri.scheme_str(), uri.authority()) {
                (Some(scheme), Some(authority)) => write!(f, "{scheme}://{authority}"),
                _ => write!(f, "{uri}"),
            },
            Self::Unix(path) => write!(f, "unix:{}", path.display()),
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
        assert!(matches!(&address, Address::Tcp(uri) if uri.port_u16() == Some(50052)));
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
        assert_eq!(Address::parse("unix:").unwrap_err(), Error::Incomplete);
        assert_eq!(Address::parse("").unwrap_err(), Error::Malformed("empty string".to_owned()));
    }

    #[test]
    #[ignore]
    fn an_address_may_be_a_socket_path() {
        let address = Address::parse("unix:/run/ukza/sessions.sock").unwrap();
        assert_eq!(address, Address::Unix("/run/ukza/sessions.sock".into()));
        assert_eq!(address.to_string(), "unix:/run/ukza/sessions.sock");
        let json = serde_json::to_string(&address).unwrap();
        assert_eq!(json, "\"unix:/run/ukza/sessions.sock\"");
        assert_eq!(serde_json::from_str::<Address>(&json).unwrap(), address);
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
