// SPDX-License-Identifier: ISC

use std::path::PathBuf;

use rand::CryptoRng;
use urf::types::station;

use crate::config::Config;
use crate::identity;
use crate::store::IDENTITIES;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Serve,
    AddSysop { operator: station::Callsign, config: String },
}

impl Command {
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, lexopt::Error> {
        use lexopt::prelude::*;
        let mut parser = lexopt::Parser::from_args(args);
        match parser.next()? {
            None => return Ok(Self::Serve),
            Some(Value(command)) if command == "add-sysop" => {}
            Some(other) => return Err(other.unexpected()),
        }
        let call = parser.value()?.string()?;
        let operator = station::Callsign::of(&call)
            .map_err(|e| lexopt::Error::Custom(format!("{call} is no callsign: {e}").into()))?;
        let config = match parser.next()? {
            None => "station.kdl".to_owned(),
            Some(Value(path)) => path.string()?,
            Some(other) => return Err(other.unexpected()),
        };
        match parser.next()? {
            None => Ok(Self::AddSysop { operator, config }),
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
