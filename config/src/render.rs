// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use kdl::{KdlNode, KdlValue};

use crate::programs::{CommandLine, Programs};
use crate::services::{GatewayCall, NodeService, ServicesConfig};
use crate::stanza::{
    addresses, ax25_address, binding, bindings, block, chat, comma_joined, convers, document,
    duration, duration_text, entry, finger, integer, lsockemud, mail, node, password_hash, path,
    prop, relay, tcp_address, value, with_children,
};
use crate::{IspConfig, Security, Transmit, ttylink};
use urf::circuit::IdleLimit;
use urf::packet::identity;
use urf::rose;
use urf::rose::Prefix;

pub(crate) fn station_config(cfg: &crate::Config) -> String {
    let mut nodes = vec![station_stanza(cfg)];
    nodes.extend(cfg.netrom.as_ref().map(netrom));
    nodes.extend(cfg.rose.as_ref().map(rose));
    nodes.extend(cfg.flexnet.as_ref().map(flexnet));
    nodes.extend(cfg.arngll.map(|a| block("arngll", vec![value("address", a.to_string())])));
    if !cfg.reserve.is_empty() {
        nodes.push(reserve(&cfg.reserve));
    }
    nodes.extend(cfg.lsockemud.as_ref().map(|l| block("lsockemud", lsockemud(l))));
    nodes.extend(cfg.ports.iter().map(port));
    nodes.extend(cfg.tls.as_ref().map(tls));
    nodes.extend(cfg.tnc.as_ref().map(tnc));
    nodes.extend(cfg.services.as_ref().map(services));
    nodes.push(telemetry(&cfg.telemetry));
    nodes.extend(cfg.isp.as_ref().map(isp));
    nodes.extend(cfg.ttylink.as_ref().map(ttylink));
    nodes.extend(
        cfg.userd.storage.as_deref().map(|dir| block("userd", vec![value("storage", path(dir))])),
    );
    nodes.extend(
        cfg.messagesd
            .storage
            .as_deref()
            .map(|dir| block("messagesd", vec![value("storage", path(dir))])),
    );
    if cfg.programs != Programs::default() {
        nodes.push(programs(&cfg.programs));
    }
    document(nodes)
}

fn programs(programs: &Programs) -> KdlNode {
    let lines = programs.in_order().into_iter();
    block("programs", lines.map(|(name, command)| command_line(name, command)).collect())
}

fn command_line(name: &str, CommandLine { program, args }: &CommandLine) -> KdlNode {
    let args = args.iter().map(|arg| entry(arg.to_str().expect("an argument is text")));
    node(name, std::iter::once(entry(path(program.as_path()))).chain(args))
}

fn netrom(netrom: &identity::Netrom) -> KdlNode {
    let mut c = vec![value("id", netrom.id.to_string())];
    c.extend(netrom.routes.iter().map(netrom_route));
    block("netrom", c)
}

fn reserve(reserve: &identity::Reserve) -> KdlNode {
    let held = |kind, address: String| node("address", [entry(kind), entry(address)]);
    let netrom = reserve.netrom.iter().map(|address| held("netrom", address.to_string()));
    let rose = reserve.rose.iter().map(|address| held("rose", address.to_string()));
    block("reserve", netrom.chain(rose).collect())
}

fn netrom_route(r: &identity::NetromRoute) -> KdlNode {
    let mut route = node(
        "route",
        [
            entry(r.neighbor.to_string()),
            prop("port", r.port.as_str()),
            prop("quality", KdlValue::Integer(i128::from(r.quality.get()))),
        ],
    );
    if let Some(inp3) = r.inp3 {
        route.push(prop("inp3", true));
        if let Some(limit) = inp3.negative_limit.unless_default() {
            route.push(prop("negative_limit", limit.to_string()));
        }
    }
    route
}

fn rose_prefix(prefix: &urf::rose::Address) -> String {
    let digits = prefix.digits();
    let kept = digits.trim_end_matches('0');
    if kept.is_empty() { "0".to_owned() } else { kept.to_owned() }
}

fn rose(rose: &identity::Rose) -> KdlNode {
    let mut c = vec![value("ax25", rose.node.ax25.to_string())];
    let addresses = std::iter::once(&rose.node.address).chain(&rose.node.coverage);
    c.extend(addresses.map(|a| value("address", a.digits())));
    c.extend(rose.routes.iter().map(rose_route));
    c.extend(rose.named_nodes.iter().map(rose_named_node));
    c.extend(rose.node.far_ends.iter().map(prefix_block));
    block("rose", c)
}

fn flexnet(flexnet: &urf::flexnet::wire::Node) -> KdlNode {
    let ssids = flexnet.addresses.ssids;
    let mut c = vec![value("id", flexnet.addresses.lowest().to_string())];
    if ssids.highest() > ssids.lowest() {
        c.push(integer("highest_ssid", u8::from(ssids.highest())));
    }
    c.extend(flexnet.neighbors.iter().map(|(address, neighbor)| {
        let mut line =
            node("neighbor", [entry(address.to_string()), prop("port", neighbor.port.as_str())]);
        if neighbor.passive {
            line.push(prop("passive", true));
        }
        if neighbor.relaxed {
            line.push(prop("relaxed", true));
        }
        line
    }));
    block("flexnet", c)
}

fn rose_route(route: &rose::wire::Route) -> KdlNode {
    node(
        "route",
        [
            entry(rose_prefix(&route.prefix)),
            prop("via", route.neighbor.to_string()),
            prop("port", route.port.as_str()),
            prop("mask", KdlValue::Integer(i128::from(route.digits.get()))),
        ],
    )
}

fn rose_named_node(named: &rose::wire::NamedNode) -> KdlNode {
    node("node", [entry(named.address.digits()), entry(named.ax25.to_string())])
}

fn prefix_block((prefix, options): (&Prefix, &BTreeSet<rose::wire::Workaround>)) -> KdlNode {
    let line = if prefix.digits() == 0 {
        node("prefix", [entry("0"), prop("mask", KdlValue::Integer(0))])
    } else {
        node("prefix", [entry(prefix.to_string())])
    };
    with_options(line, options.iter().map(ToString::to_string).collect())
}

fn with_options(line: KdlNode, options: Vec<String>) -> KdlNode {
    if options.is_empty() {
        return line;
    }
    with_children(line, vec![block("options", options.into_iter().map(KdlNode::new).collect())])
}

fn port(identity::Port { identity: port, neighbors }: &identity::Port) -> KdlNode {
    let mut c: Vec<KdlNode> =
        port.address.iter().map(|id| value("address", id.to_string())).collect();
    if !port.digipeat.is_empty() {
        c.push(node("digipeat", port.digipeat.iter().map(|id| entry(id.to_string()))));
    }
    c.extend(neighbors.iter().map(port_neighbor));
    with_children(node("port", [entry(port.port.as_str())]), c)
}

fn port_neighbor(neighbor: &identity::PortNeighbor) -> KdlNode {
    let mut line = node("neighbor", [entry(neighbor.address.to_string())]);
    if !neighbor.via.is_empty() {
        let hops: Vec<String> = neighbor.via.iter().map(ToString::to_string).collect();
        line.push(prop("via", hops.join(",")));
    }
    if let Some(mode) = neighbor.mode {
        line.push(prop("mode", mode.to_string()));
    }
    if let Some(max_calls) = neighbor.max_calls {
        line.push(prop("max_calls", KdlValue::Integer(max_calls.get().into())));
    }
    with_options(line, neighbor.options.names())
}

fn ttylink(port: &ttylink::TtyLink) -> KdlNode {
    let operator = &port.operator;
    let mut children = vec![tcp_address(&operator.address)];
    children.push(value("callsign", operator.callsign.to_string()));
    children.push(integer("slots", u64::try_from(operator.slots.get()).expect("a count fits")));
    children.extend(operator.busy.as_deref().map(|busy| value("busy", busy)));
    children.extend(operator.away.as_deref().map(|away| value("away", away)));
    let mut c = addresses(&port.addresses);
    c.push(block("operator", children));
    block("ttylink", c)
}

fn station_stanza(cfg: &crate::Config) -> KdlNode {
    let station = &cfg.station;
    let mut children = vec![value("id", station.id.to_string())];
    children.extend(station.ctext.as_deref().map(|text| value("ctext", text)));
    children.push(value("info", station.info.as_str()));
    children.push(value("locator", station.locator.as_str()));
    children.extend(
        station.position.map(|p| {
            node("position", [entry(KdlValue::Float(p.lat)), entry(KdlValue::Float(p.lon))])
        }),
    );
    children.push(value("storage", path(&cfg.storage.dir)));
    children.push(value("sockets", path(&cfg.storage.sockets)));
    children.extend(cfg.libexec.as_ref().map(|helpers| value("libexec", helpers.directory())));
    children.push(password_hash(&station.password_hash));
    children.push(duration("shutdown_grace", station.shutdown_grace));
    children.push(match station.idle_limit {
        IdleLimit::After(limit) => duration("idle_limit", limit),
        IdleLimit::Never => value("idle_limit", KdlValue::Null),
    });
    block("station", children)
}

fn tls(tls: &crate::Tls) -> KdlNode {
    let children = match tls {
        crate::Tls::Pem { cert, key } => {
            vec![value("cert_path", path(cert)), value("key_path", path(key))]
        }
        crate::Tls::SelfSigned => vec![value("auto_cert", true)],
    };
    block("tls", children)
}

fn tnc(tnc: &crate::TncConfig) -> KdlNode {
    let socket =
        |name, at: &urf::dial::SocketPath| node(name, [entry("unix"), entry(path(at.path()))]);
    let control = tnc.control.as_ref().map(|at| socket("control", at));
    let descriptors = tnc.descriptors.as_ref().map(|at| socket("descriptors", at));
    let address = daemon_address(&tnc.address);
    block("tnc", control.into_iter().chain([address]).chain(descriptors).collect())
}

fn daemon_address(address: &urf::dial::Address) -> KdlNode {
    let (kind, text) = match address {
        urf::dial::Address::Tcp { .. } => ("url", address.to_string()),
        urf::dial::Address::Unix(p) => ("unix", path(p)),
    };
    node("address", [entry(kind), entry(text)])
}

fn transmit(t: Transmit) -> KdlNode {
    value(
        "transmit",
        match t {
            Transmit::Anyone => "anyone",
            Transmit::Local => "local",
            Transmit::Proved => "proved",
        },
    )
}

fn security(name: &str, s: Security) -> KdlNode {
    value(
        name,
        match s {
            Security::None => "none",
            Security::StartTls => "starttls",
            Security::Tls => "tls",
        },
    )
}

fn telemetry(t: &urf::telemetry::TelemetryConfig) -> KdlNode {
    let mut children = Vec::new();
    children.extend(t.otlp_endpoint.as_deref().map(|e| value("otlp_endpoint", e)));
    children.extend(t.service_name.as_deref().map(|n| value("service_name", n)));
    children.push(value("log_filter", t.log_filter.as_str()));
    block("telemetry", children)
}

fn isp(isp: &IspConfig) -> KdlNode {
    let mut children = Vec::new();
    if let Some(smtp) = &isp.smtp {
        children.push(value("smtp_host", smtp.host.as_str()));
        children.push(integer("smtp_port", smtp.port));
        children.push(security("smtp_tls", smtp.security));
        children.push(value("ehlo_name", smtp.ehlo_name.as_str()));
        children.push(value("auth_needed", smtp.login.is_some()));
    }
    if let Some(pop3) = &isp.pop3 {
        children.push(value("pop3_host", pop3.host.as_str()));
        children.push(integer("pop3_port", pop3.port));
        children.push(security("pop3_tls", pop3.security));
    }
    let account = isp
        .pop3
        .as_ref()
        .map(|pop3| &pop3.login)
        .or_else(|| isp.smtp.as_ref().and_then(|smtp| smtp.login.as_ref()));
    if let Some(account) = account {
        children.push(value("account_name", account.name.as_str()));
        children.push(value("account_pass", account.password.as_str()));
    }
    children.push(value("gmail_mode", isp.gmail_mode));
    children.push(value("my_domain", isp.my_domain.as_str()));
    children.push(duration("poll_interval", isp.poll_interval));
    children
        .extend(isp.remote_email.as_ref().map(|e| value("remote_email", e.as_bstr().to_string())));
    block("isp", children)
}

fn services(svc: &ServicesConfig) -> KdlNode {
    let mut children = Vec::new();
    children.extend(svc.telnet.as_ref().map(telnet));
    children.extend(svc.ssh.as_ref().map(ssh));
    children.extend(svc.http.as_ref().map(http));
    children.extend(svc.bbs.as_ref().map(mail));
    children.extend(svc.finger.as_ref().map(finger));
    children.extend(svc.relay.as_ref().map(relay));
    children.extend(svc.spawn.iter().map(spawn));
    children.extend(svc.gateway.iter().map(gateway));
    children.extend(svc.chat.as_ref().map(chat));
    children.extend(svc.convers.as_ref().map(convers));
    if !svc.beacons.is_empty() {
        children.push(block("beacons", svc.beacons.iter().map(beacon).collect()));
    }
    children.extend(svc.heard.as_ref().map(heard));
    children.extend(svc.node.as_ref().map(node_service));
    children.extend(svc.aprs.as_ref().map(aprs));
    block("services", children)
}

fn node_service(service: &NodeService) -> KdlNode {
    let NodeService { ax25, alias, tcp } = service;
    let mut c: Vec<KdlNode> =
        ax25.iter().map(|address| ax25_address(&address.id, &address.ports)).collect();
    c.extend(alias.map(|alias| node("address", [entry("netrom"), entry(alias.to_string())])));
    c.extend(tcp.iter().map(binding));
    block("node", c)
}

fn telnet(telnet: &crate::TelnetConfig) -> KdlNode {
    let mut c = bindings(&telnet.tcp);
    c.push(transmit(telnet.transmit));
    block("telnet", c)
}

fn ssh(ssh: &crate::SshConfig) -> KdlNode {
    let mut c = bindings(&ssh.tcp);
    c.extend(ssh.host_key.as_deref().map(|k| value("host_key", path(k))));
    block("ssh", c)
}

fn http(http: &crate::HttpConfig) -> KdlNode {
    block("http", bindings(&http.tcp))
}

fn spawn(spawn: &crate::services::SpawnServiceConfig) -> KdlNode {
    let mut command = vec![entry(path(spawn.program.as_path()))];
    command.extend(spawn.args.iter().map(|a| entry(a.to_str().expect("an argument is text"))));
    let mut c = vec![node("command", command), attach(spawn.attach)];
    c.extend(addresses(&spawn.address));
    with_children(node("spawn", [entry(spawn.name.as_str())]), c)
}

fn attach(attach: crate::services::Attach) -> KdlNode {
    use crate::services::Attach;
    match attach {
        Attach::Tty => node("attach", [entry("tty")]),
        Attach::Socket => node("attach", [entry("socket")]),
        Attach::Pty { signals } => node("attach", [entry("pty"), prop("signals", signals)]),
    }
}

fn gateway(gateway: &crate::services::GatewayServiceConfig) -> KdlNode {
    let mut c = vec![gateway_call(&gateway.call)];
    c.extend(addresses(&gateway.address));
    with_children(node("gateway", [entry(gateway.name.as_str())]), c)
}

fn gateway_call(call: &GatewayCall) -> KdlNode {
    match call {
        GatewayCall::Ax25 { port, dst, via } => {
            let mut entries =
                vec![entry("ax25"), entry(dst.to_string()), prop("port", port.as_str())];
            if !via.is_empty() {
                entries.push(prop("via", comma_joined(via)));
            }
            node("call", entries)
        }
        GatewayCall::Netrom { dst } => node("call", [entry("netrom"), entry(dst.to_string())]),
    }
}

fn heard(heard: &crate::services::HeardConfig) -> KdlNode {
    block(
        "heard",
        vec![
            integer("keep", u64::try_from(heard.keep).expect("a count fits")),
            value("every", duration_text(heard.every)),
        ],
    )
}

fn aprs(aprs: &crate::AprsConfig) -> KdlNode {
    let mut c = vec![daemon_address(&aprs.address)];
    c.extend(aprs.icon_file.as_deref().map(|f| value("icon_file", f)));
    block("aprs", c)
}

fn beacon(b: &crate::services::BeaconConfig) -> KdlNode {
    let mut entries = vec![
        entry(b.text.as_str()),
        prop("name", b.name.as_str()),
        prop("to", b.to.to_string()),
        prop("every", duration_text(b.every)),
    ];
    entries.extend(b.from.as_ref().map(|from| prop("from", from.to_string())));
    if !b.via.is_empty() {
        entries.push(prop("via", comma_joined(&b.via)));
    }
    if !b.ports.is_empty() {
        entries.push(prop("port", comma_joined(&b.ports)));
    }
    node("beacon", entries)
}

mod tests;
