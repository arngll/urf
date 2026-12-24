// SPDX-License-Identifier: ISC

use std::path::PathBuf;

use argon2::Params;
use kdl::KdlDocument;
use urf::kdl::{Error, kdl_str, required};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub storage: PathBuf,
    pub password_hash: Params,
}

impl Config {
    pub fn parse(stanza: &KdlDocument) -> Result<Self, Error> {
        Ok(Self {
            storage: required(kdl_str(stanza, "storage")?, "storage")?.into(),
            password_hash: urf::config::password_hash(stanza, "password_hash")?,
        })
    }
}
