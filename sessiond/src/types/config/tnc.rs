// SPDX-License-Identifier: MIT

//! Where the protocol engine is.
//!
//! The engine serves the session interface on a gRPC endpoint, and
//! the operator writes it as a URI, `http://host:port`, or as a Unix
//! domain socket, `unix:/path`.  [`Address`] is the parsed form: a
//! URI names a scheme and a host, so attaching cannot fail on it.

use std::fmt;
use winnow::combinator::preceded;
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::rest;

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    Tcp { scheme: http::uri::Scheme, authority: http::uri::Authority },
    Unix(std::path::PathBuf),
}

impl Address {
    pub(crate) fn parse(s: &str) -> Result<Self, Error> {
        let s = s.trim();
        if let Ok(path) = preceded("unix:", rest::<_, ContextError>).parse(s) {
            if path.is_empty() {
                return Err(Error::Incomplete);
            }
            return Ok(Self::Unix(path.into()));
        }
        let uri: http::Uri =
            s.parse().map_err(|e: http::uri::InvalidUri| Error::Malformed(e.to_string()))?;
        let parts = uri.into_parts();
        let (Some(scheme), Some(authority)) = (parts.scheme, parts.authority) else {
            return Err(Error::Incomplete);
        };
        Ok(Self::Tcp { scheme, authority })
    }

    /// The URI a TCP address is dialed at: its scheme and authority,
    /// at the root.
    pub(crate) fn tcp_uri(
        scheme: &http::uri::Scheme,
        authority: &http::uri::Authority,
    ) -> http::Uri {
        http::Uri::builder()
            .scheme(scheme.clone())
            .authority(authority.clone())
            .path_and_query("/")
            .build()
            .expect("a scheme, an authority and the root path are a URI")
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tcp { scheme, authority } => write!(f, "{scheme}://{authority}"),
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
        assert!(
            matches!(&address, Address::Tcp { authority, .. } if authority.port_u16() == Some(50052))
        );
        let Address::Tcp { scheme, authority } = &address else { panic!("{address:?}") };
        assert_eq!(Address::tcp_uri(scheme, authority).to_string(), "http://127.0.0.1:50052/");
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
    fn an_address_may_be_a_socket_path() {
        let address = Address::parse("unix:/run/ukza/sessions.sock").unwrap();
        assert_eq!(address, Address::Unix("/run/ukza/sessions.sock".into()));
        assert_eq!(address.to_string(), "unix:/run/ukza/sessions.sock");
    }
}
