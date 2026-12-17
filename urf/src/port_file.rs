// SPDX-License-Identifier: ISC

use std::net::SocketAddr;

use camino::Utf8Path;
use serde::{Deserialize, Serialize};

pub use ::port_file::WriteError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Listener {
    service: String,
    address: SocketAddr,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Listeners(Vec<Listener>);

impl Listeners {
    pub fn add(&mut self, service: impl Into<String>, address: SocketAddr) {
        self.0.push(Listener { service: service.into(), address });
    }

    pub fn at(&self, service: &str) -> Option<SocketAddr> {
        self.0.iter().find(|listener| listener.service == service).map(|listener| listener.address)
    }

    pub fn publish(&self, path: Option<&Utf8Path>) -> Result<(), WriteError> {
        path.map_or(Ok(()), |path| ::port_file::write(path, self))
    }
}

impl std::fmt::Display for Listeners {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&serde_json::to_string(self).map_err(|_| std::fmt::Error)?)
    }
}

impl std::str::FromStr for Listeners {
    type Err = serde_json::Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(text)
    }
}

#[cfg(test)]
mod tests;
