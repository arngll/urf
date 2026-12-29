// SPDX-License-Identifier: ISC

use std::path::PathBuf;

use kdl::{KdlDocument, KdlNode};
use urf::kdl::{invalid, kdl_children, kdl_node, kdl_str, string_of};
use urf::station;
use urf_config::programs::Helpers;
use urf_config::{ConfigError, MailConfig};
use urf_mail::{Gateway, message};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub id: station::Id,
    pub storage: PathBuf,
    pub helpers: Helpers,
    pub gateway: Option<Gateway>,
    pub mail: MailConfig,
}

impl Config {
    pub fn parse(stanza: &KdlDocument) -> Result<Self, ConfigError> {
        let required = |key: &str| {
            kdl_str(stanza, key)?.ok_or_else(|| ConfigError::Missing(format!("messagesd.{key}")))
        };
        let id = required("id")?;
        let storage = required("storage")?;
        let libexec = required("libexec")?;
        Ok(Self {
            id: id
                .parse::<station::Id>()
                .map_err(|e| invalid("messagesd.id", &id, e.to_string()))?,
            storage: storage.into(),
            helpers: Helpers::parse(&libexec)
                .map_err(|e| invalid("messagesd.libexec", &libexec, e.to_string()))?,
            gateway: kdl_node(stanza, "isp_gateway").map(gateway).transpose()?,
            mail: kdl_children(stanza, "bbs")
                .map(MailConfig::parse)
                .transpose()?
                .unwrap_or_default(),
        })
    }
}

fn gateway(node: &KdlNode) -> Result<Gateway, ConfigError> {
    let Some(name) = node.get(0) else { return Ok(Gateway { bbs: None }) };
    let name = string_of("messagesd.isp_gateway", name)?;
    let bbs = message::At::new(&name)
        .ok_or_else(|| invalid("messagesd.isp_gateway", &name, "is not the name of a BBS"))?;
    Ok(Gateway { bbs: Some(bbs) })
}
