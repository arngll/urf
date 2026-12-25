// SPDX-License-Identifier: ISC

use std::path::PathBuf;

use kdl::{KdlDocument, KdlNode};

use super::ConfigError;
use super::services::{Destination, Name};
use super::stanza::{block, document, node, path, value};
use crate::kdl::{kdl_bool, kdl_node, kdl_str};
use crate::types::station;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Telnet {
    pub destination: Destination,
    pub srp: bool,
    pub unproved_may_transmit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ssh {
    pub host_key: PathBuf,
    pub serves: Serves,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Serves {
    Destination(Destination),
    Operator(station::Callsign),
}

fn required<T>(key: &str, given: Option<T>) -> Result<T, ConfigError> {
    given.ok_or_else(|| ConfigError::Missing(key.to_owned()))
}

fn invalid(key: &str, value: String, why: impl std::fmt::Display) -> ConfigError {
    ConfigError::InvalidValue { key: key.to_owned(), value, reason: why.to_string() }
}

fn service(settings: &KdlDocument) -> Result<Option<Name>, ConfigError> {
    kdl_str(settings, "service")?
        .map(|name| Name::parse(&name).map_err(|e| invalid("service", name, e)))
        .transpose()
}

fn destination(settings: &KdlDocument) -> Result<Option<Destination>, ConfigError> {
    let is_the_node = kdl_node(settings, "node").is_some();
    match service(settings)? {
        Some(name) if is_the_node => {
            let why = "the port is for the node or for a service";
            Err(invalid("service", name.to_string(), why))
        }
        Some(name) => Ok(Some(Destination::Service(name))),
        None => Ok(is_the_node.then_some(Destination::Node)),
    }
}

fn operator(settings: &KdlDocument) -> Result<Option<station::Callsign>, ConfigError> {
    kdl_str(settings, "operator")?
        .map(|text| station::Callsign::new(&text).map_err(|e| invalid("operator", text, e)))
        .transpose()
}

impl Destination {
    fn setting(&self) -> KdlNode {
        match self {
            Self::Node => node("node", []),
            Self::Service(name) => value("service", name.as_str()),
        }
    }
}

impl Telnet {
    pub fn stanza(&self) -> String {
        let settings = vec![
            self.destination.setting(),
            value("srp", self.srp),
            value("unproved_may_transmit", self.unproved_may_transmit),
        ];
        document(vec![block("telnet", settings)])
    }

    pub fn parse(settings: &KdlDocument) -> Result<Self, ConfigError> {
        Ok(Self {
            destination: required("service", destination(settings)?)?,
            srp: required("srp", kdl_bool(settings, "srp")?)?,
            unproved_may_transmit: required(
                "unproved_may_transmit",
                kdl_bool(settings, "unproved_may_transmit")?,
            )?,
        })
    }
}

impl Ssh {
    pub fn stanza(&self) -> String {
        let serves = match &self.serves {
            Serves::Destination(destination) => destination.setting(),
            Serves::Operator(callsign) => value("operator", callsign.to_string()),
        };
        document(vec![block("ssh", vec![value("host_key", path(&self.host_key)), serves])])
    }

    pub fn parse(settings: &KdlDocument) -> Result<Self, ConfigError> {
        let host_key = required("host_key", kdl_str(settings, "host_key")?)?.into();
        let serves = match (destination(settings)?, operator(settings)?) {
            (None, None) => return Err(ConfigError::Missing("service".to_owned())),
            (Some(destination), None) => Serves::Destination(destination),
            (None, Some(operator)) => Serves::Operator(operator),
            (Some(destination), Some(operator)) => {
                let why = match destination {
                    Destination::Node => "the port is for the node or for the operator",
                    Destination::Service(_) => "the port is for a service or for the operator",
                };
                return Err(invalid("operator", operator.to_string(), why));
            }
        };
        Ok(Self { host_key, serves })
    }
}
