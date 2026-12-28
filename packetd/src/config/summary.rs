// SPDX-License-Identifier: ISC

use super::{Config, Medium, NodeConfig, PortConfig};

impl Config {
    pub(crate) fn summary(&self) -> Vec<String> {
        let address = self.sessions.as_ref().map(|sessions| listen(&sessions.address));
        let sessions = address.unwrap_or_else(|| "not served".to_owned());
        let mut out = vec![
            node(&self.node),
            format!("control: unix {}", self.control.path().display()),
            format!("sessions: {sessions}"),
        ];
        let descriptors = self.sessions.as_ref().and_then(|sessions| sessions.descriptors.as_ref());
        out.extend(descriptors.map(|at| format!("descriptors: unix {}", at.path().display())));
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
    let within = urf::duration::friendly(node.disconnect_within);
    format!("node: max-links {}, disconnects within {within}", node.max_links)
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
        "port {} {}: modem {} channel {}, {medium}, max-frame-size {}",
        port.number, port.name, port.modem, port.channel, port.ax25.link.max_info_len
    )
}
