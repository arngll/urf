// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Design: [session-daemon](/docs/design/session-daemon.md),
//! [authentication](/docs/design/authentication.md)

pub mod local;
pub mod remote;
pub mod server;
pub mod store;

#[allow(clippy::all, clippy::pedantic)]
pub mod proto {
    tonic::include_proto!("usrv.identity.v1");
}

use std::fmt;

pub use local::Local;
pub use remote::Remote;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verified {
    Authenticated { sysop: bool },
    Failed,
    Disabled,
}

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct Flags: u32 {
        const HAS_PASSWORD = 1 << 0;
        const HAS_SRP      = 1 << 1;
        const KEY_ONLY     = 1 << 2;
        const DISABLED     = 1 << 3;
        const SYSOP        = 1 << 4;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Token(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub salt: Vec<u8>,
    pub b_pub: Vec<u8>,
    pub token: Token,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proven {
    pub server_proof: Vec<u8>,
    pub session_key: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Positions(Vec<usize>);

impl Positions {
    pub fn new(positions: Vec<usize>) -> Option<Self> {
        (!positions.is_empty()).then_some(Self(positions))
    }

    pub fn as_slice(&self) -> &[usize] {
        &self.0
    }
}

impl fmt::Display for Positions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for p in &self.0 {
            if !first {
                f.write_str(" ")?;
            }
            first = false;
            write!(f, "{p}")?;
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("identity store: {0}")]
    Store(#[from] crate::store::StoreError),
    #[error("the session daemon did not answer: {0}")]
    Unavailable(String),
}

#[async_trait::async_trait]
pub trait Identity: Send + Sync {
    async fn verify(&self, call: &str, password: &str) -> Result<Verified, Error>;
    async fn is_sysop(&self, call: &str) -> Result<bool, Error>;
    async fn set_password(&self, call: &str, password: &str) -> Result<(), Error>;
    async fn srp_challenge(&self, call: &str) -> Result<Option<Challenge>, Error>;
    async fn srp_prove(
        &self,
        token: Token,
        a_pub: &[u8],
        m1: &[u8],
    ) -> Result<Option<Proven>, Error>;
    async fn ssh_keys(&self, call: &str) -> Result<String, Error>;
    async fn set_ssh_keys(&self, call: &str, keys: &str) -> Result<(), Error>;
    async fn flags(&self, call: &str) -> Result<Flags, Error>;
    async fn set_flags(&self, call: &str, flags: Flags) -> Result<(), Error>;
    async fn sysop_challenge(&self) -> Result<Option<Positions>, Error>;
    async fn sysop_answer(&self, positions: &Positions, response: &str) -> Result<bool, Error>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Absent;

#[async_trait::async_trait]
impl Identity for Absent {
    async fn verify(&self, _call: &str, _password: &str) -> Result<Verified, Error> {
        Ok(Verified::Failed)
    }

    async fn is_sysop(&self, _call: &str) -> Result<bool, Error> {
        Ok(false)
    }

    async fn set_password(&self, _call: &str, _password: &str) -> Result<(), Error> {
        Err(Error::Unavailable("no session daemon is configured".into()))
    }

    async fn srp_challenge(&self, _call: &str) -> Result<Option<Challenge>, Error> {
        Ok(None)
    }

    async fn srp_prove(
        &self,
        _token: Token,
        _a_pub: &[u8],
        _m1: &[u8],
    ) -> Result<Option<Proven>, Error> {
        Ok(None)
    }

    async fn ssh_keys(&self, _call: &str) -> Result<String, Error> {
        Ok(String::new())
    }

    async fn set_ssh_keys(&self, _call: &str, _keys: &str) -> Result<(), Error> {
        Err(Error::Unavailable("no session daemon is configured".into()))
    }

    async fn flags(&self, _call: &str) -> Result<Flags, Error> {
        Ok(Flags::empty())
    }

    async fn set_flags(&self, _call: &str, _flags: Flags) -> Result<(), Error> {
        Err(Error::Unavailable("no session daemon is configured".into()))
    }

    async fn sysop_challenge(&self) -> Result<Option<Positions>, Error> {
        Ok(None)
    }

    async fn sysop_answer(&self, _positions: &Positions, _response: &str) -> Result<bool, Error> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_render_space_separated_and_refuse_to_be_empty() {
        let positions = Positions::new(vec![3, 7, 1, 9, 2]).unwrap();
        assert_eq!(positions.to_string(), "3 7 1 9 2");
        assert_eq!(positions.as_slice(), &[3, 7, 1, 9, 2]);
        assert!(Positions::new(vec![]).is_none());
    }

    #[tokio::test]
    async fn without_a_daemon_nobody_authenticates() {
        assert_eq!(Absent.verify("N7LEM", "hunter2").await.unwrap(), Verified::Failed);
        assert!(!Absent.is_sysop("N7LEM").await.unwrap());
        assert!(Absent.srp_challenge("N7LEM").await.unwrap().is_none());
        assert!(Absent.sysop_challenge().await.unwrap().is_none());
        assert_eq!(
            Absent.set_password("N7LEM", "hunter2").await.unwrap_err().to_string(),
            "the session daemon did not answer: no session daemon is configured"
        );
    }
}
