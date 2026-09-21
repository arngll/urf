// SPDX-License-Identifier: MIT

//! Design: [authentication](/docs/design/authentication.md)

pub mod local;
pub mod store;

use std::fmt;

use crate::types::station;

pub use local::Local;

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
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Sysop,
}

impl Role {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "sysop" => Some(Self::Sysop),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Sysop => "sysop",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Sysop => "sysop",
        })
    }
}

pub fn add_sysop(
    store: &store::Handle,
    operator: &station::Callsign,
    password: &str,
) -> Result<(), Error> {
    if password.is_empty() {
        return Err(Error::Hashing("an empty password logs nobody in".into()));
    }
    let hash = local::hash_password(password)
        .ok_or_else(|| Error::Hashing("password hashing failed".into()))?;
    let registration = crate::types::crypto::srp::register(
        &mut rand::thread_rng(),
        operator.as_bytes(),
        password.as_bytes(),
    );
    store.update(operator, move |record| {
        record.password_hash = hash;
        record.srp_salt = registration.salt;
        record.srp_verifier = registration.verifier;
        record.flags.insert(Flags::HAS_PASSWORD | Flags::HAS_SRP);
    })?;
    store.grant(operator, Role::Sysop)?;
    Ok(())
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

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("identity store: {0}")]
    Store(#[from] crate::store::StoreError),
    #[error("{0}")]
    Hashing(String),
}

#[async_trait::async_trait]
pub trait Identity: Send + Sync {
    async fn verify(&self, operator: &station::Callsign, password: &str)
    -> Result<Verified, Error>;
    async fn is_sysop(&self, operator: &station::Callsign) -> Result<bool, Error>;
    async fn set_password(&self, operator: &station::Callsign, password: &str)
    -> Result<(), Error>;
    async fn srp_challenge(&self, operator: &station::Callsign)
    -> Result<Option<Challenge>, Error>;
    async fn srp_prove(
        &self,
        token: Token,
        a_pub: &[u8],
        m1: &[u8],
    ) -> Result<Option<Proven>, Error>;
    async fn ssh_keys(&self, operator: &station::Callsign) -> Result<String, Error>;
    async fn set_ssh_keys(&self, operator: &station::Callsign, keys: &str) -> Result<(), Error>;
    async fn flags(&self, operator: &station::Callsign) -> Result<Flags, Error>;
    async fn set_flags(&self, operator: &station::Callsign, flags: Flags) -> Result<(), Error>;
    async fn roles(&self, operator: &station::Callsign) -> Result<Vec<Role>, Error>;
    async fn grant(&self, operator: &station::Callsign, role: Role) -> Result<(), Error>;
    async fn revoke(&self, operator: &station::Callsign, role: Role) -> Result<(), Error>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_role_is_named_in_lower_case_and_read_back() {
        assert_eq!(Role::Sysop.to_string(), "sysop");
        assert_eq!(Role::parse("sysop"), Some(Role::Sysop));
        assert_eq!(Role::parse("SYSOP"), None);
        assert_eq!(Role::parse("operator"), None);
    }
}
