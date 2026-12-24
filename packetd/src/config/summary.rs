// SPDX-License-Identifier: ISC

use super::{Config, Medium, NodeConfig, PortConfig};

impl Config {
    pub(crate) fn summary(&self) -> Vec<String> {
        let sessions = self.sessions.as_ref().map_or_else(|| "not served".to_owned(), listen);
        let mut out = vec![
            node(&self.node),
            format!("control: unix {}", self.control.path().display()),
            format!("sessions: {sessions}"),
        ];
        out.extend(self.modems.values().map(|m| format!("modem {}: {}", m.name, m.address)));
        let mut ports: Vec<&PortConfig> = self.ports.values().collect();
        ports.sort_by_key(|p| p.number);
        out.extend(ports.into_iter().map(port));
        if self.netrom.is_some() {
            out.push("netrom".to_owned());
        }
        if self.rose.is_some() {
            out.push("rose".to_owned());
        }
        if let Some(mqtt) = &self.mqtt {
            out.push(format!("mqtt: {}:{}", mqtt.host, mqtt.port));
        }
        out
    }
}

fn node(node: &NodeConfig) -> String {
    format!("node: max-links {}", node.max_links)
}

fn listen(address: &urf::listen::Listen) -> String {
    match address {
        urf::listen::Listen::Tcp(addr) => format!("tcp {addr}"),
        urf::listen::Listen::Unix(path) => format!("unix {}", path.display()),
    }
}

fn port(port: &PortConfig) -> String {
    let medium = match &port.medium {
        Medium::Radio(mode) => mode.to_string(),
        Medium::Wire { rate } => format!("wire at {rate} bit/s"),
    };
    format!(
        "port {} {}: modem {} channel {}, {medium}",
        port.number, port.name, port.modem, port.channel
    )
}
