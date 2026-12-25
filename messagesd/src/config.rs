// SPDX-License-Identifier: ISC

use std::path::PathBuf;

use kdl::KdlDocument;
use urf::config::{ConfigError, MailConfig};
use urf::kdl::{invalid, kdl_bool, kdl_children, kdl_str};
use urf::types::station;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub id: station::Id,
    pub storage: PathBuf,
    pub packet_logs: Option<PathBuf>,
    pub isp_gateway: bool,
    pub mail: Option<MailConfig>,
}

impl Config {
    pub fn parse(stanza: &KdlDocument) -> Result<Self, ConfigError> {
        let required = |key: &str| {
            kdl_str(stanza, key)?.ok_or_else(|| ConfigError::Missing(format!("messagesd.{key}")))
        };
        let id = required("id")?;
        let storage = required("storage")?;
        Ok(Self {
            id: station::Id::parse(&id).map_err(|e| invalid("messagesd.id", &id, e.to_string()))?,
            storage: storage.into(),
            packet_logs: kdl_str(stanza, "packet_logs")?.map(PathBuf::from),
            isp_gateway: kdl_bool(stanza, "isp_gateway")?.unwrap_or(false),
            mail: kdl_children(stanza, "bbs").map(MailConfig::parse).transpose()?,
        })
    }
}
