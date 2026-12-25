// SPDX-License-Identifier: ISC

use std::path::PathBuf;

use rand::CryptoRng;
use urf::station;
use urf::store::StoreError;

use crate::config::Config;
use crate::identity;
use crate::identity::totp::Secret;
use crate::store::IDENTITIES;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Serve,
    AddSysop { operator: station::Callsign, config: String },
    SetTotp { operator: station::Callsign, config: String },
    RemoveTotp { operator: station::Callsign, config: String },
}

impl Command {
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, lexopt::Error> {
        use lexopt::prelude::*;
        let mut parser = lexopt::Parser::from_args(args);
        let about: fn(station::Callsign, String) -> Self = match parser.next()? {
            None => return Ok(Self::Serve),
            Some(Value(command)) if command == "add-sysop" => {
                |operator, config| Self::AddSysop { operator, config }
            }
            Some(Value(command)) if command == "set-totp" => {
                |operator, config| Self::SetTotp { operator, config }
            }
            Some(Value(command)) if command == "remove-totp" => {
                |operator, config| Self::RemoveTotp { operator, config }
            }
            Some(other) => return Err(other.unexpected()),
        };
        let call = parser.value()?.string()?;
        let operator = station::Callsign::of(&call)
            .map_err(|e| lexopt::Error::Custom(format!("{call} is no callsign: {e}").into()))?;
        let config = match parser.next()? {
            None => "station.kdl".to_owned(),
            Some(Value(path)) => path.string()?,
            Some(other) => return Err(other.unexpected()),
        };
        match parser.next()? {
            None => Ok(about(operator, config)),
            Some(other) => Err(other.unexpected()),
        }
    }
}

pub fn add_sysop(
    config: &Config,
    rng: &mut impl CryptoRng,
    operator: &station::Callsign,
    password: &str,
) -> Result<PathBuf, identity::Error> {
    let path = urf::store::db_path(&config.storage, IDENTITIES)?;
    let store = identity::store::Handle::open(&path)?;
    identity::add_sysop(&store, rng, &config.password_hash, operator, password)?;
    Ok(path)
}

pub fn set_totp(
    config: &Config,
    operator: &station::Callsign,
    secret: &Secret,
) -> Result<PathBuf, StoreError> {
    let path = urf::store::db_path(&config.storage, IDENTITIES)?;
    identity::store::Handle::open(&path)?.set_totp(operator, secret)?;
    Ok(path)
}

pub fn remove_totp(config: &Config, operator: &station::Callsign) -> Result<PathBuf, StoreError> {
    let path = urf::store::db_path(&config.storage, IDENTITIES)?;
    identity::store::Handle::open(&path)?.remove_totp(operator)?;
    Ok(path)
}

pub fn enrollment(station: &station::Id, operator: &station::Callsign, secret: &Secret) -> String {
    format!("secret: {}\n{}\n", secret.base32(), secret.uri(station, operator))
}
