// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use urf::circuit::IdleLimit;
use urf::flexnet;
use urf::packet::identity::{NetromRoute, Port, PortNeighbor, Reserve};
use urf::port::{self, Ports};
use urf::rose;
use urf::rose::Prefix;
use urf::station;
use urf::station::wire::PortIdentity;
use urf::transport;
use urf_config::destinations::{Destinations, Service};
use urf_config::lsockemud;
use urf_config::programs::CommandLine;
use urf_config::services::{
    Address, Attach, BeaconConfig, GatewayCall, GatewayServiceConfig, NodeService, ServicesConfig,
    SpawnServiceConfig, TcpBinding,
};
use urf_config::{
    ForwardRemoteConfig, ForwardVia, MailBeaconConfig, MailConfig, Security, TncConfig,
};

use crate::services::ui_beacon::{HEADERS_DST, MAIL_FOR_DST};

pub fn summary(sc: &urf_config::Config, destinations: &Destinations) -> Vec<String> {
    let mut out = station_lines(sc);
    if let Some(svc) = &sc.services {
        if let Some(node) = &svc.node {
            out.push(node_line(sc.station.id, node, destinations));
        }
        out.extend(listener_lines(svc));
        if let Some(mail) = &svc.bbs {
            out.extend(bbs_lines(mail));
        }
    }
    if let Some(mail) = sc.mail() {
        out.extend(mail.forward_remotes.iter().filter(|p| p.enabled).map(partner));
    }
    if let Some(svc) = &sc.services {
        out.extend(program_lines(svc));
    }
    if let Some(aprs) = sc.aprs() {
        out.push(format!("aprs: at {}", aprs.address));
    }
    if let Some(isp) = &sc.isp {
        out.push(isp_line(isp));
    }
    out.extend(sc.ttylink.as_ref().map(ttylink_line));
    out
}

fn station_lines(sc: &urf_config::Config) -> Vec<String> {
    let mut out = vec![format!("station: {}", sc.station.id)];
    if let Some(netrom) = &sc.netrom {
        out.push(format!("netrom: {}", netrom.id));
        out.extend(netrom.routes.iter().map(netrom_route));
    }
    if let Some(rose) = &sc.rose {
        out.push(rose_line(&rose.node, &sc.held().rose));
        out.extend(rose.routes.iter().map(rose_route));
        out.extend(rose.named_nodes.iter().map(rose_named_node));
        out.extend(rose.node.far_ends.iter().map(rose_prefix));
    }
    out.extend(sc.flexnet.iter().flat_map(flexnet_lines));
    out.extend(sc.arngll.map(|address| format!("arngll: {address}")));
    out.extend(reserve_line(&sc.reserve));
    out.extend(sc.ports.iter().flat_map(port_lines));
    out.push(sc.tnc.as_ref().map_or_else(|| "tnc: not attached".to_string(), tnc_line));
    out.extend(sc.programs.in_order().into_iter().map(started));
    out.extend(sc.lsockemud.iter().flat_map(lsockemud_lines));
    match &sc.tls {
        Some(urf_config::Tls::SelfSigned) => {
            out.push("tls: self-signed certificate".to_string());
        }
        Some(urf_config::Tls::Pem { cert, key }) => {
            out.push(format!("tls: {} with key {}", cert.display(), key.display()));
        }
        None => {}
    }
    out.extend(password_hash(&sc.station.password_hash));
    out.extend(shutdown(sc.station.shutdown_grace));
    out.extend(idle_limit(sc.station.idle_limit));
    out
}

fn tnc_line(tnc: &TncConfig) -> String {
    let mut line = format!("tnc: {}", tnc.address);
    if let Some(control) = &tnc.control {
        line.push_str(&format!(", configured at {control}"));
    }
    if let Some(descriptors) = &tnc.descriptors {
        line.push_str(&format!(", calls handed over at {descriptors}"));
    }
    line
}

fn started((name, command): (&str, &CommandLine)) -> String {
    format!("starts {name}: {command}")
}

fn lsockemud_lines(lsockemud: &lsockemud::Config) -> Vec<String> {
    let mut out = vec![format!("starts lsockemud: serves {}", lsockemud.socket.display())];
    if !lsockemud.allow_routing_updates {
        out.push("lsockemud refuses routing updates".to_owned());
    }
    out.extend(lsockemud.interfaces.iter().map(|interface| {
        format!("lsockemud interface {}: {}", interface.name, interface.addressing)
    }));
    out.extend(lsockemud.users.iter().map(|user| format!("lsockemud {user}")));
    let neighbors = lsockemud.neighbors.to_string();
    out.extend(neighbors.lines().map(|neighbor| format!("lsockemud {neighbor}")));
    out
}

fn netrom_route(route: &NetromRoute) -> String {
    let NetromRoute { neighbor, port, quality, inp3 } = route;
    let mut line = format!("netrom route {neighbor}: on port {port}, quality {}", quality.get());
    if let Some(inp3) = inp3 {
        line.push_str(", inp3");
        if let Some(limit) = inp3.negative_limit.unless_default() {
            line.push_str(&format!(", negative_limit {limit}"));
        }
    }
    line
}

fn flexnet_lines(node: &flexnet::wire::Node) -> Vec<String> {
    let mut out = vec![format!("flexnet: {}", node.addresses)];
    out.extend(node.neighbors.iter().map(|(address, neighbor)| {
        let passive = if neighbor.passive { ", passive" } else { "" };
        let relaxed = if neighbor.relaxed { ", relaxed" } else { "" };
        format!("flexnet neighbor {address}: on port {}{passive}{relaxed}", neighbor.port)
    }));
    out
}

fn rose_line(node: &rose::wire::Node, held: &BTreeSet<urf::rose::Address>) -> String {
    let mut line = format!("rose: {} at {}", node.ax25, node.address);
    let covered: Vec<String> = node.coverage.iter().chain(held).map(ToString::to_string).collect();
    if !covered.is_empty() {
        line.push_str(&format!(", covers {}", covered.join(", ")));
    }
    line
}

fn rose_route(route: &rose::wire::Route) -> String {
    let prefix = digits_and_mask(&route.prefix.prefix(route.digits.get()));
    format!("rose route {prefix}: via {} on port {}", route.neighbor, route.port)
}

fn rose_named_node(node: &rose::wire::NamedNode) -> String {
    format!("rose node {}: at {}", node.ax25, node.address)
}

fn rose_prefix((prefix, options): (&Prefix, &BTreeSet<rose::wire::Workaround>)) -> String {
    let options: Vec<String> = options.iter().map(ToString::to_string).collect();
    format!("rose prefix {}: options {}", digits_and_mask(prefix), options.join(" "))
}

fn digits_and_mask(prefix: &Prefix) -> String {
    if prefix.digits() == 0 { "0 mask 0".to_owned() } else { prefix.to_string() }
}

fn reserve_line(reserve: &Reserve) -> Option<String> {
    let netrom = reserve.netrom.iter().map(|address| format!("netrom {address}"));
    let rose = reserve.rose.iter().map(|address| format!("rose {address}"));
    let held: Vec<String> = netrom.chain(rose).collect();
    (!held.is_empty()).then(|| format!("reserve: {}", held.join(", ")))
}

fn port_lines(port: &Port) -> impl Iterator<Item = String> {
    let name = &port.identity.port;
    let neighbors = port.neighbors.iter().map(|neighbor| neighbor_line(name, neighbor));
    port_line(&port.identity).into_iter().chain(neighbors)
}

fn port_line(identity: &PortIdentity) -> Option<String> {
    let PortIdentity { port, digipeat, address } = identity;
    let mut settings = Vec::new();
    if let Some(address) = address {
        settings.push(format!("address {address}"));
    }
    if !digipeat.is_empty() {
        let aliases: Vec<String> = digipeat.iter().map(ToString::to_string).collect();
        settings.push(format!("digipeats for {}", aliases.join(", ")));
    }
    (!settings.is_empty()).then(|| format!("port {port}: {}", settings.join(", ")))
}

fn neighbor_line(port: &port::Name, neighbor: &PortNeighbor) -> String {
    let PortNeighbor { address, via, mode, max_calls, options } = neighbor;
    let mut line = format!("neighbor {address}: on port {port}");
    if !via.is_empty() {
        line.push_str(&format!(", via {}", hops(via)));
    }
    if let Some(mode) = mode {
        line.push_str(&format!(", mode {mode}"));
    }
    if let Some(max_calls) = max_calls {
        line.push_str(&format!(", max_calls {}", max_calls.get()));
    }
    let options = options.names();
    if !options.is_empty() {
        line.push_str(&format!(", options {}", options.join(" ")));
    }
    line
}

fn password_hash(params: &argon2::Params) -> Option<String> {
    (*params != argon2::Params::DEFAULT).then(|| {
        format!(
            "password_hash: memory_kib {}, passes {}, lanes {}",
            params.m_cost(),
            params.t_cost(),
            params.p_cost()
        )
    })
}

fn shutdown(grace: std::time::Duration) -> Option<String> {
    if grace == urf_config::DEFAULT_SHUTDOWN_GRACE {
        return None;
    }
    Some(if grace.is_zero() {
        "shutdown: does not wait for the sessions".to_owned()
    } else {
        let grace = urf::duration::friendly(grace);
        format!("shutdown: waits up to {grace} for the sessions")
    })
}

fn idle_limit(limit: IdleLimit) -> Option<String> {
    if limit == urf_config::DEFAULT_IDLE_LIMIT {
        return None;
    }
    Some(match limit {
        IdleLimit::After(limit) => format!("idle limit: {}", urf::duration::friendly(limit)),
        IdleLimit::Never => "idle limit: never".to_owned(),
    })
}

fn bound(name: &str, tcp: Option<&[TcpBinding]>) -> Option<String> {
    tcp.map(|tcp| format!("{name}: {}", bindings(tcp)))
}

fn node_line(station: station::Id, node: &NodeService, destinations: &Destinations) -> String {
    let of_the_node =
        |id| destinations.service_for(&transport::Address::Station(id)) == Service::Node;
    let mut answered: Vec<_> = destinations.ids().filter(|(id, _)| of_the_node(**id)).collect();
    answered.sort_by_key(|(id, _)| (**id != station, **id));
    let ax25 = answered.into_iter().map(|(id, ports)| ax25_address(id, ports));
    let alias = node.alias.iter().map(|alias| format!("{alias} (NET/ROM)"));
    let tcp = node.tcp.iter().map(binding);
    let at: Vec<String> = ax25.chain(alias).chain(tcp).collect();
    if at.is_empty() {
        return "node: answers at no address of its own".to_owned();
    }
    format!("node: answers at {}", at.join(", "))
}

fn listener_lines(svc: &ServicesConfig) -> Vec<String> {
    [
        bound("telnet", svc.telnet.as_ref().map(|s| &*s.tcp)),
        bound("ssh", svc.ssh.as_ref().map(|s| &*s.tcp)),
        bound("http", svc.http.as_ref().map(|s| &*s.tcp)),
        bound("finger", svc.finger.as_ref().map(|s| &*s.tcp)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn bbs_lines(mail: &MailConfig) -> Vec<String> {
    let mut out = Vec::new();
    if !mail.address.is_empty() {
        out.push(format!("bbs: answers at {}", addresses(&mail.address)));
    }
    out.extend(
        [
            bound("smtp", mail.listeners.smtp.as_ref().map(|s| &*s.tcp)),
            bound("pop3", mail.listeners.pop3.as_ref().map(|s| &*s.tcp)),
            bound("nntp", mail.listeners.nntp.as_ref().map(|s| &*s.tcp)),
            bound("imap", mail.listeners.imap.as_ref().map(|s| &*s.tcp)),
        ]
        .into_iter()
        .flatten(),
    );
    if let Some(ftp) = &mail.listeners.ftp {
        let ports = ftp.passive_ports;
        out.push(format!(
            "ftp: {} (passive {}-{})",
            bindings(&ftp.tcp),
            ports.first(),
            ports.last()
        ));
    }
    if let Some(abtp) = &mail.abtp {
        out.push(format!("abtp: answers at {}", addresses_or(abtp.address(), "no address")));
    }
    out.extend(mail.beacon.iter().flat_map(mail_beacon_lines));
    out
}

fn mail_beacon_lines(beacon: &MailBeaconConfig) -> Vec<String> {
    let MailBeaconConfig { every, ports, headers, mail_for } = beacon;
    let on = on_ports(ports);
    let every = urf::duration::friendly(*every);
    let line = |dst| format!("mail beacon: to {dst} {on} every {every}");
    let mut out = Vec::new();
    if *headers {
        out.push(line(HEADERS_DST));
    }
    if *mail_for {
        out.push(line(MAIL_FOR_DST));
    }
    out
}

fn program_lines(svc: &ServicesConfig) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(chat) = &svc.chat {
        out.push(format!("chat: answers at {}", addresses_or(&chat.address, "the node prompt")));
    }
    if let Some(convers) = &svc.convers {
        out.push(format!(
            "convers: answers at {}",
            addresses_or(&convers.address, "the node prompt")
        ));
    }
    out.extend(bound("relay", svc.relay.as_ref().map(|s| &*s.tcp)));
    out.extend(svc.spawn.iter().map(spawn_line));
    out.extend(svc.gateway.iter().map(gateway));
    out.extend(svc.beacons.iter().map(beacon_line));
    out
}

fn spawn_line(spawn: &SpawnServiceConfig) -> String {
    let SpawnServiceConfig { name, program, args, attach, address } = spawn;
    let command = std::iter::once(program.to_string())
        .chain(args.iter().map(|arg| arg.to_string_lossy().into_owned()))
        .collect::<Vec<_>>()
        .join(" ");
    let attach = match attach {
        Attach::Tty => "tty",
        Attach::Socket => "socket",
        Attach::Pty { signals: true } => "pty",
        Attach::Pty { signals: false } => "pty signals=#false",
    };
    let answers = addresses_or(address, "no address");
    format!("spawn {name}: {command}, attach {attach}, answers at {answers}")
}

fn beacon_line(beacon: &BeaconConfig) -> String {
    let BeaconConfig { name, from, to, via, ports, every, text: _ } = beacon;
    let mut line = format!("beacon {name}: to {to}");
    if !via.is_empty() {
        line.push_str(&format!(" via {}", hops(via)));
    }
    if let Some(from) = from {
        line.push_str(&format!(" as {from}"));
    }
    line.push_str(&format!(" {} every {}", on_ports(ports), urf::duration::friendly(*every)));
    line
}

fn gateway(gateway: &GatewayServiceConfig) -> String {
    let GatewayServiceConfig { name, call, address } = gateway;
    let (dst, over) = match call {
        GatewayCall::Ax25 { port, dst, via } => (dst, ax25_route(port, via)),
        GatewayCall::Netrom { dst } => (dst, "NET/ROM".to_owned()),
    };
    let answers = addresses_or(address, "no address");
    format!("gateway {name}: calls {dst} over {over}, answers at {answers}")
}

fn isp_line(isp: &urf_config::IspConfig) -> String {
    let mut parts = Vec::new();
    if let Some(smtp) = &isp.smtp {
        parts.push(format!("smtp {}:{} ({})", smtp.host, smtp.port, security(smtp.security)));
    }
    if let Some(pop3) = &isp.pop3 {
        parts.push(format!("pop3 {}:{} ({})", pop3.host, pop3.port, security(pop3.security)));
    }
    format!("isp: {}", parts.join(", "))
}

fn ttylink_line(port: &urf_config::ttylink::TtyLink) -> String {
    let operator = &port.operator;
    format!(
        "ttylink: answers at {}; {} takes {} calls over SSH on {}",
        addresses(&port.addresses),
        operator.callsign,
        operator.slots,
        operator.address
    )
}

fn bindings(tcp: &[TcpBinding]) -> String {
    tcp.iter().map(binding).collect::<Vec<_>>().join(", ")
}

fn binding(TcpBinding { addr, tls }: &TcpBinding) -> String {
    match tls {
        Some(_) => format!("{addr} (tls)"),
        None => addr.to_string(),
    }
}

fn addresses(list: &[Address]) -> String {
    list.iter().map(address).collect::<Vec<_>>().join(", ")
}

fn address(address: &Address) -> String {
    match address {
        Address::Tcp(tcp) => binding(tcp),
        Address::Ax25 { id, ports } => ax25_address(id, ports),
        Address::Netrom { alias, quality } => format!("{alias} (quality {quality})"),
    }
}

fn ax25_address(id: &station::Id, ports: &Ports) -> String {
    match ports {
        Ports::Every => id.to_string(),
        Ports::Only(ports) => format!("{id} ({})", on_ports(ports)),
    }
}

fn on_ports(ports: &[port::Name]) -> String {
    if ports.is_empty() {
        return "on every port".to_owned();
    }
    format!("on port {}", ports.join(", "))
}

fn addresses_or(address: &[Address], none: &str) -> String {
    if address.is_empty() { none.to_owned() } else { addresses(address) }
}

fn partner(p: &ForwardRemoteConfig) -> String {
    let id = &p.id;
    let protocol = p.protocol();
    let via = match &p.via {
        ForwardVia::Netrom => "NET/ROM".to_string(),
        ForwardVia::Ax25 { port, via } => ax25_route(port, via),
    };
    let timer = match p.fwd_interval {
        Some(interval) => format!("every {}", urf::duration::friendly(interval)),
        None => "on no timer".to_owned(),
    };
    format!("forward: {id} {timer} by {protocol} over {via}")
}

fn ax25_route(port: &port::Name, via: &[station::Id]) -> String {
    if via.is_empty() {
        return format!("AX.25 port {port}");
    }
    format!("AX.25 port {port} via {}", hops(via))
}

fn hops(via: &[station::Id]) -> String {
    via.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
}

fn security(s: Security) -> &'static str {
    match s {
        Security::None => "plain",
        Security::StartTls => "starttls",
        Security::Tls => "tls",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf_config::testing;

    fn lines(kdl: &str) -> Vec<String> {
        let config = testing::parse(kdl).unwrap();
        summary(&config, &Destinations::from_config(&config).unwrap())
    }

    #[test]
    fn the_reserve_line_lists_the_addresses_held_for_other_programs() {
        let got = lines(
            r#"
station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf" }
netrom {
    id "KZ2X-3"
}
rose {
    ax25 "KZ2X"
    address "3100617001"
}
reserve {
    address netrom "KZ2X-6"
    address rose "3100617002"
    address netrom "KZ2X-5"
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: KZ2X",
                "netrom: KZ2X-3",
                "rose: KZ2X at 3100617001, covers 3100617002",
                "reserve: netrom KZ2X-5, netrom KZ2X-6, rose 3100617002",
                "tnc: not attached"
            ]
        );
    }

    #[test]
    fn the_summary_lists_the_rose_node_the_static_routes_of_both_protocols_and_the_named_nodes() {
        let got = lines(
            r#"
station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf" }
netrom {
    id "KZ2X-3"
    route "KZ2Y-7" port="vhf" quality=200 inp3=#true
    route "KZ2Z" port="uhf" quality=120
    route "KZ2W" port="uhf" quality=120 inp3=#true negative_limit="none"
}
rose {
    ax25 "KZ2X-9"
    address "3100617001"
    address "3100617005"
    route "2080" via="KZ2Y-11" port="vhf"
    route "3100555123" via="KZ2Z-11" port="uhf"
    node "2080175526" "F6BVP-10"
    node "2080175520" "F6BVP-8"
}
reserve { address rose "3100617003"; }
tnc { address unix "/run/packetd/client.sock" }
lsockemud {
    interface "rscheck0" { rose { address "3100617002"; }; }
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: KZ2X",
                "netrom: KZ2X-3",
                "netrom route KZ2Y-7: on port vhf, quality 200, inp3",
                "netrom route KZ2Z: on port uhf, quality 120",
                "netrom route KZ2W: on port uhf, quality 120, inp3, negative_limit none",
                "rose: KZ2X-9 at 3100617001, covers 3100617005, 3100617002, 3100617003",
                "rose route 2080: via KZ2Y-11 on port vhf",
                "rose route 3100555123: via KZ2Z-11 on port uhf",
                "rose node F6BVP-10: at 2080175526",
                "rose node F6BVP-8: at 2080175520",
                "reserve: rose 3100617003",
                "tnc: unix:/run/packetd/client.sock",
                "starts lsockemud: serves /run/lsockemud/lsockemud.sock",
                "lsockemud interface rscheck0: rose 3100617002",
            ]
        );
    }

    #[test]
    fn the_summary_lists_each_ports_neighbors_with_their_options_in_one_order() {
        let got = lines(
            r#"
station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf" }
rose {
    ax25 "KZ2X-9"
    address "3100617001"
    route "2080" via="KZ2Y-11" port="vhf"
}
reserve { address rose "3100617003"; }
port "vhf" {
    neighbor "KZ2Y-11" {
        options {
            nointerrupts
            segment_unnegotiated
            long_info_fields
        }
    }
    neighbor "KZ2Z" via="KZ2W-1,KZ2W-2" mode="G3RUH9600 IL2PC" max_calls=254 {
        options { calls_survive_link_reset; dce_when_restarts_cross; message_per_packet; }
    }
}
port "uhf" {
    address "KZ2X-1"
    neighbor "KZ2Z"
}
port "hf" {
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: KZ2X",
                "rose: KZ2X-9 at 3100617001, covers 3100617003",
                "rose route 2080: via KZ2Y-11 on port vhf",
                "reserve: rose 3100617003",
                "neighbor KZ2Y-11: on port vhf, \
                 options long_info_fields segment_unnegotiated nointerrupts",
                "neighbor KZ2Z: on port vhf, via KZ2W-1,KZ2W-2, mode G3RUH9600 IL2PC, \
                 max_calls 254, options message_per_packet dce_when_restarts_cross \
                 calls_survive_link_reset",
                "port uhf: address KZ2X-1",
                "neighbor KZ2Z: on port uhf",
                "tnc: not attached",
            ]
        );
    }

    #[test]
    fn a_rose_route_shows_the_digits_its_mask_counts() {
        let got = lines(
            r#"
station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf" }
rose {
    ax25 "KZ2X-9"
    address "3100617001"
    route "2080" via="KZ2Y-11" port="vhf" mask=3
    route "2080" via="KZ2Y-11" port="vhf" mask=6
    route "0" via="KZ2Z-11" port="uhf" mask=0
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: KZ2X",
                "rose: KZ2X-9 at 3100617001",
                "rose route 208: via KZ2Y-11 on port vhf",
                "rose route 208000: via KZ2Y-11 on port vhf",
                "rose route 0 mask 0: via KZ2Z-11 on port uhf",
                "tnc: not attached",
            ]
        );
    }

    #[test]
    fn the_summary_lists_the_rose_prefixes_the_arngll_address_and_each_ports_own_addresses() {
        let got = lines(
            r#"
station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf" }
rose {
    ax25 "KZ2X-9"
    address "3100617001"
    prefix "3100555" {
        options { resend_after_reset; }
    }
    route "2080" via="KZ2Y-11" port="vhf"
    prefix "2080" {
        options {
            nointerrupts
            message_per_packet
            long_data_packets
        }
    }
    prefix "0" mask=0 {
        options { message_per_packet; }
    }
}
arngll { address "KZ2X/1"; }
reserve { address rose "3100617003"; }
port "vhf" {
    neighbor "KZ2Y-11"
    digipeat "KZ2X-7" "RELAY"
    address "KZ2X-1"
}
port "uhf" {
    digipeat "RELAY"
}
port "hf" {
    address "KZ2X-2"
}
port "sixm" {
    neighbor "KZ2Z"
}
port "tenm" {
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: KZ2X",
                "rose: KZ2X-9 at 3100617001, covers 3100617003",
                "rose route 2080: via KZ2Y-11 on port vhf",
                "rose prefix 0 mask 0: options message_per_packet",
                "rose prefix 2080: options long_data_packets message_per_packet nointerrupts",
                "rose prefix 3100555: options resend_after_reset",
                "arngll: KZ2X/1",
                "reserve: rose 3100617003",
                "port vhf: address KZ2X-1, digipeats for KZ2X-7, RELAY",
                "neighbor KZ2Y-11: on port vhf",
                "port uhf: digipeats for RELAY",
                "port hf: address KZ2X-2",
                "neighbor KZ2Z: on port sixm",
                "tnc: not attached",
            ]
        );
    }

    #[test]
    fn the_summary_names_everything_that_would_run() {
        let got = lines(
            r#"
station {
    id "N7LEM"
    storage "/var/lib/urf"
    sockets "/run/urf"
}
netrom {
    id "N7LEM"
}
tls {
    auto_cert #true
}
tnc {
    address url "http://127.0.0.1:9100"
}
services {
    aprs { address url "http://127.0.0.1:60053" }
    node {
        address tcp "127.0.0.1" 8009
        address netrom "LEM"
        address ax25 "N7LEM-9"
    }
    telnet { address tcp "127.0.0.1" 8010; address tcp "::1" 8010 }
    ssh { address tcp "*" 8022 }
    http { address tcp "*" 8080 }
    finger { address tcp "127.0.0.1" 79 }
    bbs {
        address ax25 "N7LEM-1"
        address netrom "LEMBBS" quality=200
        smtp { address tcp "127.0.0.1" 2525 }
        ftp { address tcp "127.0.0.1" 2121; passive_ports 50000 50100 }
        abtp { address ax25 "N7LEM-3" }
        forward_remote {
            id "VK2DOT"
            fwd_interval 600
            ax25 port="vhf0"
            abtp password="s3cret" id="VK2DOT-3"
        }
        forward_remote {
            id "W1AW"
        }
    }
    chat {
        address ax25 "N7LEM-2"
        address netrom "LEMCHT" quality=255
    }
    convers {
        channel "wx" 3
    }
    relay { address tcp "127.0.0.1" 8772 }
    spawn "WX" {
        command "/usr/local/bin/wx" "--raw"
        address ax25 "N7LEM-4"
        attach "pty"
    }
}
isp {
    smtp_host "smtp.example.net"
    smtp_port 587
    pop3_host "pop.example.net"
    pop3_port 995
    account_name "n7lem"
}
ttylink {
    address ax25 "N7LEM-6"
    address tcp "*" 87
    operator {
        address tcp "127.0.0.1" 9030
        callsign "N7LEM"
        slots 2
    }
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: N7LEM",
                "netrom: N7LEM",
                "tnc: http://127.0.0.1:9100",
                "tls: self-signed certificate",
                "node: answers at N7LEM, N7LEM-9, LEM (NET/ROM), 127.0.0.1:8009",
                "telnet: 127.0.0.1:8010, [::1]:8010",
                "ssh: [::]:8022",
                "http: [::]:8080",
                "finger: 127.0.0.1:79",
                "bbs: answers at N7LEM-1, LEMBBS (quality 200)",
                "smtp: 127.0.0.1:2525",
                "ftp: 127.0.0.1:2121 (passive 50000-50100)",
                "abtp: answers at N7LEM-3",
                "forward: VK2DOT every 10m by ABTP at VK2DOT-3 over AX.25 port vhf0",
                "forward: W1AW every 1h by FBB over NET/ROM",
                "chat: answers at N7LEM-2, LEMCHT (quality 255)",
                "convers: answers at the node prompt",
                "relay: 127.0.0.1:8772",
                "spawn WX: /usr/local/bin/wx --raw, attach pty, answers at N7LEM-4",
                "aprs: at http://127.0.0.1:60053",
                "isp: smtp smtp.example.net:587 (starttls), pop3 pop.example.net:995 (tls)",
                "ttylink: answers at N7LEM-6, [::]:87; N7LEM takes 2 calls over SSH on 127.0.0.1:9030",
            ]
        );
    }

    #[test]
    fn the_summary_lists_each_gateway_with_the_call_it_places_and_its_addresses() {
        let got = lines(
            r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    gateway "DX" {
        call ax25 "W7DXC-3" port="vhf"
        address ax25 "N7LEM-5"
        address netrom "LEMDX" quality=200
    }
    gateway "HILL" {
        call ax25 "W7DXC-4" port="uhf" via="K7AAA,K7BBB-1"
        address tcp "127.0.0.1" 8011
    }
    gateway "FAR" {
        call netrom "W1AW-7"
        address ax25 "N7LEM-6"
    }
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: N7LEM",
                "tnc: not attached",
                "gateway DX: calls W7DXC-3 over AX.25 port vhf, answers at N7LEM-5, LEMDX (quality 200)",
                "gateway HILL: calls W7DXC-4 over AX.25 port uhf via K7AAA,K7BBB-1, answers at 127.0.0.1:8011",
                "gateway FAR: calls W1AW-7 over NET/ROM, answers at N7LEM-6",
            ]
        );
    }

    #[test]
    fn an_address_limited_to_some_ports_is_listed_with_them() {
        let got = lines(
            r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    node {
        address ax25 "N7LEM-9" ports="uhf0,udp0"
        address ax25 "N7LEM" ports="vhf0"
        address ax25 "N7LEM-8"
    }
    bbs {
        address ax25 "N7LEM-1" ports="vhf0"
        address netrom "LEMBBS" quality=200
        abtp { address ax25 "N7LEM-3" ports="uhf0" }
    }
    gateway "FAR" {
        call netrom "W1AW-7"
        address ax25 "N7LEM-5" ports="vhf0,uhf0"
        address ax25 "N7LEM-6"
    }
}
ttylink {
    address ax25 "N7LEM-4" ports="vhf0"
    operator {
        address tcp "127.0.0.1" 9030
        callsign "N7LEM"
        slots 2
    }
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: N7LEM",
                "tnc: not attached",
                "node: answers at N7LEM (on port vhf0), N7LEM-8, N7LEM-9 (on port uhf0, udp0)",
                "bbs: answers at N7LEM-1 (on port vhf0), LEMBBS (quality 200)",
                "abtp: answers at N7LEM-3 (on port uhf0)",
                "gateway FAR: calls W1AW-7 over NET/ROM, \
                 answers at N7LEM-5 (on port vhf0, uhf0), N7LEM-6",
                "ttylink: answers at N7LEM-4 (on port vhf0); \
                 N7LEM takes 2 calls over SSH on 127.0.0.1:9030",
            ]
        );
    }

    #[test]
    fn a_services_tcp_address_with_tls_is_listed_as_a_listeners_is() {
        let got = lines(
            r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
tls { auto_cert #true }
services {
    node { address tcp "127.0.0.1" 8009 { tls {} } }
    telnet { address tcp "127.0.0.1" 992 { tls {} } }
    chat {
        address tcp "127.0.0.1" 8011
        address tcp "127.0.0.1" 8012 { tls {} }
    }
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: N7LEM",
                "tnc: not attached",
                "tls: self-signed certificate",
                "node: answers at N7LEM, 127.0.0.1:8009 (tls)",
                "telnet: 127.0.0.1:992 (tls)",
                "chat: answers at 127.0.0.1:8011, 127.0.0.1:8012 (tls)",
            ]
        );
    }

    #[test]
    fn the_summary_lists_each_beacon_with_its_digipeaters() {
        let got = lines(
            r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    beacons {
        beacon to="ID" every="30m" "N7LEM/N"
        beacon to="BEACON" via="BROCK" every="30m" port="vhf0" "N7LEM Unix"
        beacon name="NEWS" from="N7LEM-1" to="ALL" via="K7AAA,K7BBB-1" every="1h" port="vhf0,uhf0" "News"
    }
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: N7LEM",
                "tnc: not attached",
                "beacon ID: to ID on every port every 30m",
                "beacon BEACON: to BEACON via BROCK on port vhf0 every 30m",
                "beacon NEWS: to ALL via K7AAA,K7BBB-1 as N7LEM-1 on port vhf0, uhf0 every 1h",
            ]
        );
    }

    #[test]
    fn the_summary_says_how_each_spawn_services_program_is_attached() {
        let got = lines(
            r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    spawn "A" { command "/bin/a"; attach "tty"; address ax25 "N7LEM-1" }
    spawn "B" { command "/bin/b"; attach "socket"; address ax25 "N7LEM-2" }
    spawn "C" { command "/bin/c"; attach "pty"; address ax25 "N7LEM-3" }
    spawn "D" { command "/bin/d"; attach "pty" signals=#false; address ax25 "N7LEM-4" }
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: N7LEM",
                "tnc: not attached",
                "spawn A: /bin/a, attach tty, answers at N7LEM-1",
                "spawn B: /bin/b, attach socket, answers at N7LEM-2",
                "spawn C: /bin/c, attach pty, answers at N7LEM-3",
                "spawn D: /bin/d, attach pty signals=#false, answers at N7LEM-4",
            ]
        );
    }

    fn lines_with_mail_beacon(beacon: &str) -> Vec<String> {
        lines(&format!(
            "station {{ id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\n\
             services {{ bbs {{ beacon {{ {beacon} }}; }}; }}\n"
        ))
    }

    #[test]
    fn the_summary_lists_both_mail_beacons_on_every_port_unless_told_otherwise() {
        assert_eq!(
            lines_with_mail_beacon("every \"30m\""),
            [
                "station: N7LEM",
                "tnc: not attached",
                "mail beacon: to FBB on every port every 30m",
                "mail beacon: to MAIL on every port every 30m",
            ]
        );
    }

    #[test]
    fn the_summary_lists_only_the_mail_beacons_that_are_sent() {
        assert_eq!(
            lines_with_mail_beacon("every \"1h\"; port \"vhf0\" \"uhf0\"; mail_for #false"),
            [
                "station: N7LEM",
                "tnc: not attached",
                "mail beacon: to FBB on port vhf0, uhf0 every 1h",
            ]
        );
        assert_eq!(
            lines_with_mail_beacon("every \"1h\"; headers #false"),
            ["station: N7LEM", "tnc: not attached", "mail beacon: to MAIL on every port every 1h",]
        );
        assert_eq!(
            lines_with_mail_beacon("every \"1h\"; headers #false; mail_for #false"),
            ["station: N7LEM", "tnc: not attached"]
        );
    }

    #[test]
    fn a_partner_forwarded_mbl_style_is_listed_as_mbl() {
        let got = lines(
            r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    bbs {
        forward_remote {
            id "W1AW"
            mbl
        }
    }
}
"#,
        );
        assert_eq!(
            got,
            ["station: N7LEM", "tnc: not attached", "forward: W1AW every 1h by MBL over NET/ROM",]
        );
    }

    #[test]
    fn a_node_block_that_names_no_address_leaves_the_node_at_the_stations() {
        assert_eq!(
            lines(
                "station { id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }\n\
                 services { node {}; }\n"
            ),
            ["station: N7LEM", "tnc: not attached", "node: answers at N7LEM"]
        );
    }

    #[test]
    fn a_node_block_that_names_the_stations_address_lists_it_once() {
        assert_eq!(
            lines(
                "station { id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }\n\
                 services { node { address ax25 \"N7LEM-9\"; address ax25 \"N7LEM\" }; }\n"
            ),
            ["station: N7LEM", "tnc: not attached", "node: answers at N7LEM, N7LEM-9"]
        );
    }

    #[test]
    fn a_node_does_not_answer_at_the_stations_address_when_a_service_does() {
        assert_eq!(
            lines(
                "station { id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }\n\
                 services { node {}; bbs { address ax25 \"N7LEM\" }; }\n"
            ),
            [
                "station: N7LEM",
                "tnc: not attached",
                "node: answers at no address of its own",
                "bbs: answers at N7LEM",
            ]
        );
    }

    #[test]
    fn a_service_with_no_address_says_where_it_is_reached_if_anywhere() {
        let got = lines(
            r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    bbs { abtp {}; }
    chat {}
    spawn "WX" {
        command "/usr/local/bin/wx"
        attach "pty"
    }
    gateway "FAR" {
        call netrom "W1AW-7"
    }
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: N7LEM",
                "tnc: not attached",
                "abtp: answers at no address",
                "chat: answers at the node prompt",
                "spawn WX: /usr/local/bin/wx, attach pty, answers at no address",
                "gateway FAR: calls W1AW-7 over NET/ROM, answers at no address",
            ]
        );
    }

    #[test]
    fn the_summary_names_each_program_that_would_be_started_in_order() {
        let got = lines(
            r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
tnc { address unix "/run/packetd/client.sock" }
programs {
    aprsd "aprsd" "/etc/urf/aprsd.kdl"
    packetd "packetd" "/etc/urf/packetd.kdl"
    ipmodemd "ipmodemd" "/etc/urf/axudp.kdl"
    ipmodemd "ipmodemd" "--port-file" "/run/axtcp.ports" "/etc/urf/axtcp.kdl"
    modem "/opt/tw/timberwolf" "/etc/urf/timberwolf.kdl"
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: N7LEM",
                "tnc: unix:/run/packetd/client.sock",
                "starts modem: /opt/tw/timberwolf /etc/urf/timberwolf.kdl",
                "starts ipmodemd: ipmodemd /etc/urf/axudp.kdl",
                "starts ipmodemd: ipmodemd --port-file /run/axtcp.ports /etc/urf/axtcp.kdl",
                "starts packetd: packetd /etc/urf/packetd.kdl",
                "starts aprsd: aprsd /etc/urf/aprsd.kdl",
            ]
        );
    }

    #[test]
    fn the_summary_lists_what_lsockemud_would_serve_and_the_neighbors_with_their_options() {
        let got = lines(
            r#"
station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf" }
netrom { id "KZ2X-3" }
tnc { address unix "/run/packetd/client.sock" }
programs {
    kissemud "kissemud"
}
lsockemud {
    interface "axcheck0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
    interface "nrcheck0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
    user 1000 "KZ2X"
    neighbor "KZ2Y-5" { options { drop_first_datagram_octet; }; }
    neighbor "KZ2Z"
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: KZ2X",
                "netrom: KZ2X-3",
                "tnc: unix:/run/packetd/client.sock",
                "starts kissemud: kissemud",
                "starts lsockemud: serves /run/lsockemud/lsockemud.sock",
                "lsockemud interface axcheck0: ax25 KZ2X-1 on vhf",
                "lsockemud interface nrcheck0: netrom KZ2X-2 alias KZNODE",
                "lsockemud user 1000 KZ2X",
                "lsockemud neighbor KZ2Y-5 drop_first_datagram_octet",
                "lsockemud neighbor KZ2Z",
            ]
        );
    }

    #[test]
    fn the_summary_says_when_lsockemud_refuses_routing_updates() {
        let got = |line: &str| {
            lines(&format!(
                "station {{ id \"KZ2X\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\n\
                 tnc {{ address unix \"/run/packetd/client.sock\" }}\n\
                 lsockemud {{\n    user 1000 \"KZ2X\"\n    {line}\n}}\n"
            ))
        };
        let allowed = [
            "station: KZ2X",
            "tnc: unix:/run/packetd/client.sock",
            "starts lsockemud: serves /run/lsockemud/lsockemud.sock",
            "lsockemud user 1000 KZ2X",
        ];
        assert_eq!(got(""), allowed);
        assert_eq!(got("allow_routing_updates #true"), allowed);
        assert_eq!(
            got("allow_routing_updates #false"),
            [
                "station: KZ2X",
                "tnc: unix:/run/packetd/client.sock",
                "starts lsockemud: serves /run/lsockemud/lsockemud.sock",
                "lsockemud refuses routing updates",
                "lsockemud user 1000 KZ2X",
            ]
        );
    }

    #[test]
    fn the_summary_says_how_long_a_shutdown_waits_when_it_is_not_a_minute() {
        let got = |line: &str| {
            lines(&format!(
                "station {{\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n    {line}\n}}\n"
            ))
        };
        assert_eq!(got("shutdown_grace \"60s\""), ["station: N7LEM", "tnc: not attached"]);
        assert_eq!(
            got("shutdown_grace \"5m\""),
            ["station: N7LEM", "tnc: not attached", "shutdown: waits up to 5m for the sessions"]
        );
        assert_eq!(
            got("shutdown_grace 0"),
            ["station: N7LEM", "tnc: not attached", "shutdown: does not wait for the sessions"]
        );
    }

    #[test]
    fn the_summary_gives_the_idle_limit_when_it_is_not_five_minutes() {
        let got = |line: &str| {
            lines(&format!(
                "station {{\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n    {line}\n}}\n"
            ))
        };
        assert_eq!(got("idle_limit \"5m\""), ["station: N7LEM", "tnc: not attached"]);
        assert_eq!(
            got("idle_limit \"30m\""),
            ["station: N7LEM", "tnc: not attached", "idle limit: 30m"]
        );
        assert_eq!(
            got("idle_limit #null"),
            ["station: N7LEM", "tnc: not attached", "idle limit: never"]
        );
    }

    #[test]
    fn a_daemon_config_summarises_its_own_sections() {
        let got = lines(
            r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
"#,
        );
        assert_eq!(got, ["station: N7LEM", "tnc: not attached"]);
        let got = lines(
            r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
tnc {
    control unix "/run/packetd-control/control.sock"
    address unix "/run/packetd/client.sock"
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: N7LEM",
                "tnc: unix:/run/packetd/client.sock, \
                 configured at unix:/run/packetd-control/control.sock",
            ]
        );
        let got = lines(
            r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
tnc {
    control unix "/run/packetd-control/control.sock"
    address unix "/run/packetd/client.sock"
    descriptors unix "/run/packetd/descriptors.sock"
}
"#,
        );
        assert_eq!(
            got,
            [
                "station: N7LEM",
                "tnc: unix:/run/packetd/client.sock, \
                 configured at unix:/run/packetd-control/control.sock, \
                 calls handed over at unix:/run/packetd/descriptors.sock",
            ]
        );
    }
}
