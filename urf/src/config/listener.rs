// SPDX-License-Identifier: ISC

use std::path::PathBuf;

use kdl::KdlDocument;

use super::ConfigError;
use super::services::Name;
use super::stanza::{block, document, path, value};
use crate::kdl::{kdl_bool, kdl_str};
use crate::types::station;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Telnet {
    pub service: Name,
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
    Service(Name),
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

fn operator(settings: &KdlDocument) -> Result<Option<station::Callsign>, ConfigError> {
    kdl_str(settings, "operator")?
        .map(|text| station::Callsign::new(&text).map_err(|e| invalid("operator", text, e)))
        .transpose()
}

impl Telnet {
    pub fn stanza(&self) -> String {
        let settings = vec![
            value("service", self.service.as_str()),
            value("srp", self.srp),
            value("unproved_may_transmit", self.unproved_may_transmit),
        ];
        document(vec![block("telnet", settings)])
    }

    pub fn parse(settings: &KdlDocument) -> Result<Self, ConfigError> {
        Ok(Self {
            service: required("service", service(settings)?)?,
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
            Serves::Service(service) => value("service", service.as_str()),
            Serves::Operator(callsign) => value("operator", callsign.to_string()),
        };
        document(vec![block("ssh", vec![value("host_key", path(&self.host_key)), serves])])
    }

    pub fn parse(settings: &KdlDocument) -> Result<Self, ConfigError> {
        let host_key = required("host_key", kdl_str(settings, "host_key")?)?.into();
        let serves = match (service(settings)?, operator(settings)?) {
            (None, None) => return Err(ConfigError::Missing("service".to_owned())),
            (Some(service), None) => Serves::Service(service),
            (None, Some(operator)) => Serves::Operator(operator),
            (Some(_), Some(operator)) => {
                let why = "the port is for a service or for the operator";
                return Err(invalid("operator", operator.to_string(), why));
            }
        };
        Ok(Self { host_key, serves })
    }
}
