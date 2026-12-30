// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use protocol::paclen::Range;
use urf::netrom::codec::frame::Frame;
use urf::netrom::wire::DATAGRAM_MOST;

use super::{Config, Medium, NetromConfig, NodeConfig, PortConfig, SpanningTree, SwitchName};

const NETROM_LONGEST: usize = Frame::HEADERS_LEN + DATAGRAM_MOST;

impl Config {
    pub(crate) fn summary(&self) -> Vec<String> {
        let address = self.client.as_ref().map(|client| listen(&client.address));
        let client = address.unwrap_or_else(|| "not served".to_owned());
        let mut out = vec![
            node(&self.node),
            format!("control: unix {}", self.control.path().display()),
            format!("clients: {client}"),
        ];
        let descriptors = self.client.as_ref().and_then(|client| client.descriptors.as_ref());
        out.extend(descriptors.map(|at| format!("descriptors: unix {}", at.path().display())));
        out.extend(self.modems.values().map(|m| format!("modem {}: {}", m.name, m.address)));
        let mut ports: Vec<&PortConfig> = self.ports.values().collect();
        ports.sort_by_key(|p| p.number);
        out.extend(ports.iter().copied().map(port));
        out.extend(switches(&ports, &self.spanning_trees));
        if let Some(netrom) = &self.netrom {
            out.push("netrom".to_owned());
            out.extend(ports.iter().filter_map(|port| own_interval(port, netrom)));
            out.extend(ports.iter().filter_map(|port| short_of_netrom(port, netrom)));
        }
        if self.rose.is_some() {
            out.push("rose".to_owned());
        }
        if self.flexnet.is_some() {
            out.push("flexnet".to_owned());
            let finding = ports.iter().filter(|port| port.find_flexnet_neighbors);
            out.extend(finding.map(|port| finds_flexnet_neighbors(port)));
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
    let size = port.ax25.link.max_info_len;
    let paclen = port.ax25.paclen;
    let cut_to =
        if paclen == Range::up_to(size) { String::new() } else { format!(", paclen {paclen}") };
    format!(
        "port {} {}: modem {} channel {}, {medium}, max-frame-size {size}{cut_to}",
        port.number, port.name, port.modem, port.channel
    )
}

fn switches(ports: &[&PortConfig], trees: &BTreeMap<SwitchName, SpanningTree>) -> Vec<String> {
    let mut joined: BTreeMap<&SwitchName, Vec<&str>> = BTreeMap::new();
    for port in ports {
        if let Some(switch) = &port.switch {
            joined.entry(switch).or_default().push(&port.name);
        }
    }
    joined
        .into_iter()
        .map(|(switch, ports)| {
            let tree = trees.get(switch).map(spanning_tree).unwrap_or_default();
            format!("switch {switch}: ports {}{tree}", ports.join(", "))
        })
        .collect()
}

fn spanning_tree(tree: &SpanningTree) -> String {
    format!("; spanning tree, priority {}", tree.priority)
}

fn own_interval(port: &PortConfig, netrom: &NetromConfig) -> Option<String> {
    let own = port.netrom.as_ref()?.broadcast_interval?;
    (own != netrom.broadcast_interval).then(|| {
        let own = urf::duration::friendly(own);
        let node = urf::duration::friendly(netrom.broadcast_interval);
        format!(
            "netrom on port {} {}: NODES goes out every {own}, and not at the node's interval of \
             {node}",
            port.number, port.name
        )
    })
}

fn finds_flexnet_neighbors(port: &PortConfig) -> String {
    format!(
        "flexnet on port {} {}: announces the node to FLXNET and finds neighbors",
        port.number, port.name
    )
}

fn short_of_netrom(port: &PortConfig, netrom: &NetromConfig) -> Option<String> {
    let size = usize::from(port.ax25.link.max_info_len.get());
    let paclen = usize::from(port.ax25.paclen.ceiling().get());
    port.netrom.as_ref().filter(|_| paclen < NETROM_LONGEST)?;
    let data = paclen.saturating_sub(Frame::HEADERS_LEN).max(1).min(netrom.paclen.get().into());
    let dropped = if size < NETROM_LONGEST {
        format!(", and a frame passed on for another node is dropped if it is longer than {size}")
    } else {
        String::new()
    };
    Some(format!(
        "netrom on port {} {}: on a link that does not segment, a circuit sends at most {data} \
         octets of data in a frame{dropped}",
        port.number, port.name
    ))
}
