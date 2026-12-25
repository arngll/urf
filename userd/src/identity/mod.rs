// SPDX-License-Identifier: ISC

//! Design: [users](/docs/userd/design/users.md)

pub mod local;
pub mod store;
pub mod totp;

use rand::CryptoRng;

use urf::station;

pub use argon2::Params;
pub use local::{Argon2Hash, CHALLENGE_TTL, Credentials, Local};
pub use userd_client::auth::{Challenge, Flags, Role, Roles, Token};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verified {
    Authenticated { roles: Roles },
    Failed,
    Disabled,
}

pub fn add_sysop(
    store: &store::Handle,
    rng: &mut impl CryptoRng,
    params: &Params,
    operator: &station::Callsign,
    password: &str,
) -> Result<(), Error> {
    let credentials = Credentials::new(rng, params, operator, password)?;
    store.update(operator, move |record| record.set(credentials))?;
    store.grant(operator, Role::Sysop)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proven {
    pub operator: station::Callsign,
    pub server_proof: Vec<u8>,
    pub session_key: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("identity store: {0}")]
    Store(#[from] urf::store::StoreError),
    #[error("an empty password logs nobody in")]
    EmptyPassword,
    #[error("password hashing: {0}")]
    Hashing(argon2::password_hash::Error),
    #[error("the hashing task did not finish: {0}")]
    Joined(#[from] tokio::task::JoinError),
}
