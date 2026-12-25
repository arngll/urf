// SPDX-License-Identifier: ISC

use std::path::PathBuf;

use kdl::KdlDocument;
use urf::config::{ChatConfig, ConfigError, ConversConfig};
use urf::kdl::{invalid, kdl_children, kdl_str};
use urf::station;
use urf::types::netrom;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub id: station::Id,
    pub alias: Option<netrom::Alias>,
    pub publisher: PathBuf,
    pub chat: Option<ChatConfig>,
    pub convers: Option<ConversConfig>,
}

impl Config {
    pub fn parse(stanza: &KdlDocument) -> Result<Self, ConfigError> {
        let required = |key: &str| {
            kdl_str(stanza, key)?.ok_or_else(|| ConfigError::Missing(format!("chatd.{key}")))
        };
        let id = required("id")?;
        let publisher = required("publisher")?;
        let alias = kdl_str(stanza, "alias")?
            .map(|alias| {
                netrom::Alias::parse(&alias)
                    .map_err(|e| invalid("chatd.alias", &alias, e.to_string()))
            })
            .transpose()?;
        Ok(Self {
            id: station::Id::parse(&id).map_err(|e| invalid("chatd.id", &id, e.to_string()))?,
            alias,
            publisher: publisher.into(),
            chat: kdl_children(stanza, "chat").map(ChatConfig::parse).transpose()?,
            convers: kdl_children(stanza, "convers").map(ConversConfig::parse).transpose()?,
        })
    }
}

#[cfg(test)]
mod tests;
