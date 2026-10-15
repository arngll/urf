// SPDX-License-Identifier: ISC

use super::{Config, Medium, NodeConfig, PortConfig};

impl Config {
    pub(crate) fn summary(&self) -> Vec<String> {
        let mut out = vec![node(&self.node), format!("sessions: {}", listen(&self.sessions))];
        out.extend(self.modems.values().map(|m| format!("modem {}: {}", m.name, m.address)));
        let mut ports: Vec<&PortConfig> = self.ports.values().collect();
        ports.sort_by_key(|p| p.number);
        out.extend(ports.into_iter().map(port));
        if let Some(netrom) = &self.netrom {
            let callsign =
                netrom.callsign.map_or_else(|| self.node.callsign.to_string(), |id| id.to_string());
            out.push(format!("netrom: {callsign}, routes {}", netrom.routes.len()));
        }
        if let Some(rose) = &self.rose {
            out.push(format!("rose: {}, routes {}", rose.address, rose.routes.len()));
        }
        if let Some(mqtt) = &self.mqtt {
            out.push(format!("mqtt: {}:{}", mqtt.host, mqtt.port));
        }
        out
    }
}

fn node(node: &NodeConfig) -> String {
    let hamaddr = node.hamaddr.to_callsign();
    if node.alias.is_blank() {
        format!("node: {}, hamaddr {hamaddr}", node.callsign)
    } else {
        format!("node: {}, alias {}, hamaddr {hamaddr}", node.callsign, node.alias)
    }
}

fn listen(address: &urf::listen::Listen) -> String {
    match address {
        urf::listen::Listen::Tcp(addr) => format!("tcp {addr}"),
        urf::listen::Listen::Unix(path) => format!("unix {}", path.display()),
    }
}

fn port(port: &PortConfig) -> String {
    let medium = match &port.medium {
        Medium::Radio { modulation, framing } => format!("{modulation} {framing}"),
        Medium::Wire { rate } => format!("wire at {rate} bit/s"),
    };
    format!(
        "port {} {}: modem {} channel {}, {medium}",
        port.number, port.name, port.modem, port.channel
    )
}
