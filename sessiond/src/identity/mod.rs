// SPDX-License-Identifier: MIT

//! Design: [authentication](/docs/design/authentication.md)

pub mod local;
pub mod store;

use rand::{CryptoRng, RngCore};

use crate::types::station;

pub use argon2::Params;
pub use local::{Argon2Hash, Credentials, Local};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verified {
    Authenticated { sysop: bool },
    Failed,
    Disabled,
}

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct Flags: u32 {
        const KEY_ONLY     = 1 << 2;
        const DISABLED     = 1 << 3;
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display, strum::EnumString, strum::IntoStaticStr,
)]
#[strum(serialize_all = "lowercase")]
pub enum Role {
    Sysop,
}

pub fn add_sysop(
    store: &store::Handle,
    rng: &mut (impl CryptoRng + RngCore),
    params: &Params,
    operator: &station::Callsign,
    password: &str,
) -> Result<(), Error> {
    let credentials = Credentials::new(rng, params, operator, password)?;
    store.update(operator, move |record| record.set(credentials))?;
    store.grant(operator, Role::Sysop)?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Token(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Challenge {
    pub salt: Vec<u8>,
    pub b_pub: Vec<u8>,
    pub token: Token,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Proven {
    pub server_proof: Vec<u8>,
    pub session_key: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("identity store: {0}")]
    Store(#[from] crate::store::StoreError),
    #[error("an empty password logs nobody in")]
    EmptyPassword,
    #[error("password hashing: {0}")]
    Hashing(argon2::password_hash::Error),
    #[error("the hashing task did not finish: {0}")]
    Joined(#[from] tokio::task::JoinError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_role_is_named_in_lower_case_and_read_back() {
        assert_eq!(Role::Sysop.to_string(), "sysop");
        assert_eq!(<&'static str>::from(Role::Sysop), "sysop");
        assert_eq!("sysop".parse::<Role>().ok(), Some(Role::Sysop));
        assert_eq!("SYSOP".parse::<Role>().ok(), None);
        assert_eq!("operator".parse::<Role>().ok(), None);
    }
}
