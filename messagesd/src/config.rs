// SPDX-License-Identifier: ISC

use std::path::PathBuf;

use kdl::KdlDocument;
use urf::kdl::{Error, invalid, kdl_str, required};
use urf::types::station;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub id: station::Id,
    pub storage: PathBuf,
}

impl Config {
    pub fn parse(stanza: &KdlDocument) -> Result<Self, Error> {
        let id = required(kdl_str(stanza, "id")?, "id")?;
        let storage = required(kdl_str(stanza, "storage")?, "storage")?;
        Ok(Self {
            id: station::Id::parse(&id).map_err(|e| invalid("id", &id, e.to_string()))?,
            storage: storage.into(),
        })
    }
}
