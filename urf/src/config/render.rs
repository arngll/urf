// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::time::Duration;

use kdl::{KdlDocument, KdlEntry, KdlEntryFormat, KdlNode, KdlValue};

use crate::config::services::{Address, Bindings, GatewayCall, Ports, ServicesConfig, TcpBinding};
use crate::config::{
    self, AtCall, FilterResult, ForwardRemoteConfig, ForwardVia, Forwarding, IspConfig,
    LifetimeOverride, MailConfig, Security, Transmit, ttylink,
};
use crate::packet::identity;
use crate::types::ha;
use crate::types::rose::Prefix;
use crate::wire::rose;

pub(crate) fn station_config(cfg: &crate::config::Config) -> String {
    let mut nodes = vec![station_stanza(cfg)];
    nodes.extend(cfg.netrom.as_ref().map(netrom));
    nodes.extend(cfg.rose.as_ref().map(rose));
    nodes.extend(cfg.arngll.map(|a| block("arngll", vec![value("address", a.to_string())])));
    nodes.extend(cfg.ports.iter().map(port));
    nodes.extend(cfg.tls.as_ref().map(tls));
    nodes.extend(cfg.tnc.as_ref().map(tnc));
    nodes.extend(cfg.services.as_ref().map(services));
    nodes.push(telemetry(&cfg.telemetry));
    nodes.extend(cfg.isp.as_ref().map(isp));
    nodes.extend(cfg.ttylink.as_ref().map(ttylink));
    nodes.extend(cfg.userd.clone());
    document(nodes)
}

fn netrom(netrom: &identity::Netrom) -> KdlNode {
    let mut c = vec![value("id", netrom.id.to_string())];
    c.extend(netrom.alias.map(|alias| value("alias", alias.to_string())));
    c.extend(netrom.own_addresses.iter().map(|id| value("own_address", id.to_string())));
    c.extend(netrom.routes.iter().map(netrom_route));
    block("netrom", c)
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
    if r.inp3 {
        route.push(prop("inp3", true));
    }
    route
}

fn rose_prefix(prefix: &crate::types::rose::Address) -> String {
    let digits = prefix.digits();
    let kept = digits.trim_end_matches('0');
    if kept.is_empty() { "0".to_owned() } else { kept.to_owned() }
}

fn rose(rose: &identity::Rose) -> KdlNode {
    let mut c = vec![value("ax25", rose.node.ax25.to_string())];
    let addresses = std::iter::once(&rose.node.address).chain(&rose.node.coverage);
    c.extend(addresses.map(|a| value("address", a.digits())));
    c.extend(rose.routes.iter().map(rose_route));
    c.extend(rose.node.far_ends.iter().map(prefix_block));
    block("rose", c)
}

fn rose_route(route: &rose::Route) -> KdlNode {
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

fn prefix_block((prefix, options): (&Prefix, &BTreeSet<rose::Workaround>)) -> KdlNode {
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
        line.push(prop("max-calls", KdlValue::Integer(max_calls.get().into())));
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

fn document(nodes: Vec<KdlNode>) -> String {
    let mut doc = KdlDocument::new();
    doc.nodes_mut().extend(nodes);
    doc.autoformat();
    doc.to_string()
}

fn node(name: &str, entries: impl IntoIterator<Item = KdlEntry>) -> KdlNode {
    let mut node = KdlNode::new(name);
    for entry in entries {
        node.push(entry);
    }
    node
}

fn entry(v: impl Into<KdlValue>) -> KdlEntry {
    let v = v.into();
    let mut e = KdlEntry::new(v.clone());
    if let KdlValue::String(text) = &v {
        e.set_format(quoted(text));
    }
    e
}

fn prop(name: &str, v: impl Into<KdlValue>) -> KdlEntry {
    let v = v.into();
    let mut e = KdlEntry::new_prop(name, v.clone());
    if let KdlValue::String(text) = &v {
        e.set_format(quoted(text));
    }
    e
}

fn quoted(text: &str) -> KdlEntryFormat {
    let mut repr = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' | '"' => {
                repr.push('\\');
                repr.push(c);
            }
            ' '..='~' => repr.push(c),
            _ => repr.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
        }
    }
    repr.push('"');
    KdlEntryFormat {
        value_repr: repr,
        leading: " ".to_owned(),
        trailing: " ".to_owned(),
        autoformat_keep: true,
        ..KdlEntryFormat::default()
    }
}

fn value(name: &str, v: impl Into<KdlValue>) -> KdlNode {
    node(name, [entry(v)])
}

fn integer(name: &str, n: impl Into<i128>) -> KdlNode {
    value(name, KdlValue::Integer(n.into()))
}

fn block(name: &str, children: Vec<KdlNode>) -> KdlNode {
    with_children(KdlNode::new(name), children)
}

fn with_children(mut node: KdlNode, children: Vec<KdlNode>) -> KdlNode {
    let mut doc = KdlDocument::new();
    doc.nodes_mut().extend(children);
    node.set_children(doc);
    node
}

fn path(p: &std::path::Path) -> String {
    p.to_str().expect("a configured path is text").to_owned()
}

fn items(name: &str, texts: impl IntoIterator<Item = String>) -> Option<KdlNode> {
    let dashes: Vec<KdlNode> = texts.into_iter().map(|text| value("-", text)).collect();
    (!dashes.is_empty()).then(|| block(name, dashes))
}

fn comma_joined<T: std::fmt::Display>(list: &[T]) -> String {
    list.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
}

fn duration(name: &str, d: Duration) -> KdlNode {
    if d.subsec_nanos() == 0 { integer(name, d.as_secs()) } else { value(name, duration_text(d)) }
}

fn duration_or_block(name: &str, d: Duration) -> KdlNode {
    if d.subsec_nanos() == 0 {
        integer(name, d.as_secs())
    } else {
        block(name, vec![integer("secs", d.as_secs()), integer("nanos", d.subsec_nanos())])
    }
}

fn duration_text(d: Duration) -> String {
    format!("PT{}.{:09}S", d.as_secs(), d.subsec_nanos())
}

fn station_stanza(cfg: &crate::config::Config) -> KdlNode {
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
    children.push(value("storage", path(&cfg.storage.sqlite_data_dir)));
    children.extend(cfg.storage.sockets.as_deref().map(|dir| value("sockets", path(dir))));
    let params = &station.password_hash;
    children.push(block(
        "password_hash",
        vec![
            integer("memory_kib", params.m_cost()),
            integer("passes", params.t_cost()),
            integer("lanes", params.p_cost()),
        ],
    ));
    children.push(duration("max_data_wait", station.max_data_wait));
    block("station", children)
}

fn tls(tls: &config::Tls) -> KdlNode {
    let children = match tls {
        config::Tls::Pem { cert, key } => {
            vec![value("cert_path", path(cert)), value("key_path", path(key))]
        }
        config::Tls::SelfSigned => vec![value("auto_cert", true)],
    };
    block("tls", children)
}

fn tnc(tnc: &config::TncConfig) -> KdlNode {
    let control = tnc.control.as_ref();
    let mut children: Vec<KdlNode> = control
        .map(|at| node("control", [entry("unix"), entry(path(at.path()))]))
        .into_iter()
        .collect();
    children.push(daemon_address(&tnc.address));
    block("tnc", children)
}

fn daemon_address(address: &crate::dial::Address) -> KdlNode {
    let (kind, text) = match address {
        crate::dial::Address::Tcp { .. } => ("url", address.to_string()),
        crate::dial::Address::Unix(p) => ("unix", path(p)),
    };
    node("address", [entry(kind), entry(text)])
}

fn tcp_address(addr: &std::net::SocketAddr) -> KdlNode {
    node(
        "address",
        [entry("tcp"), entry(addr.ip().to_string()), entry(KdlValue::Integer(addr.port().into()))],
    )
}

fn binding(binding: &TcpBinding) -> KdlNode {
    let address = tcp_address(&binding.addr);
    match &binding.tls {
        None => address,
        Some(tls) => with_children(address, vec![binding_tls(tls)]),
    }
}

fn binding_tls(tls: &config::services::Tls) -> KdlNode {
    match tls {
        config::services::Tls::Station => block("tls", Vec::new()),
        config::services::Tls::Own(own) => {
            block("tls", vec![value("cert", path(&own.cert)), value("key", path(&own.key))])
        }
    }
}

fn bindings(tcp: &Bindings) -> Vec<KdlNode> {
    tcp.iter().map(binding).collect()
}

fn addresses(list: &[Address]) -> Vec<KdlNode> {
    list.iter()
        .map(|address| match address {
            Address::Tcp(b) => binding(b),
            Address::Ax25 { id, ports } => {
                let mut entries = vec![entry("ax25"), entry(id.to_string())];
                if let Ports::Only(names) = ports {
                    entries.push(prop("ports", comma_joined(names)));
                }
                node("address", entries)
            }
            Address::Netrom { alias, quality } => node(
                "address",
                [
                    entry("netrom"),
                    entry(alias.to_string()),
                    prop("quality", KdlValue::Integer(quality.get().into())),
                ],
            ),
        })
        .collect()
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

fn telemetry(t: &crate::telemetry::TelemetryConfig) -> KdlNode {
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
    children.extend(isp.remote_email.as_deref().map(|e| value("remote_email", e)));
    block("isp", children)
}

fn services(svc: &ServicesConfig) -> KdlNode {
    let mut children = Vec::new();
    children.extend(svc.telnet.as_ref().map(telnet));
    children.extend(svc.ssh.as_ref().map(ssh));
    children.extend(svc.http.as_ref().map(http));
    children.extend(svc.bbs.as_ref().map(mail));
    children.extend(svc.finger.as_ref().map(|f| block("finger", bindings(&f.tcp))));
    children.extend(svc.relay.as_ref().map(relay));
    children.extend(svc.spawn.iter().map(spawn));
    children.extend(svc.gateway.iter().map(gateway));
    children.extend(svc.chat.as_ref().map(chat));
    children.extend(svc.convers.as_ref().map(convers));
    if !svc.beacons.is_empty() {
        children.push(block("beacons", svc.beacons.iter().map(beacon).collect()));
    }
    children.extend(svc.heard.as_ref().map(heard));
    children.extend(svc.node.as_ref().map(|n| block("node", addresses(n.address()))));
    children.extend(svc.aprs.as_ref().map(aprs));
    block("services", children)
}

fn telnet(telnet: &config::TelnetConfig) -> KdlNode {
    let mut c = bindings(&telnet.tcp);
    c.push(transmit(telnet.transmit));
    block("telnet", c)
}

fn ssh(ssh: &config::SshConfig) -> KdlNode {
    let mut c = bindings(&ssh.tcp);
    c.extend(ssh.host_key.as_deref().map(|k| value("host_key", path(k))));
    c.push(transmit(ssh.transmit));
    block("ssh", c)
}

fn http(http: &config::HttpConfig) -> KdlNode {
    block("http", bindings(&http.tcp))
}

fn relay(relay: &config::RelayConfig) -> KdlNode {
    let mut c = bindings(&relay.tcp);
    c.push(value("fallback_to_relay", relay.fallback_to_relay));
    c.push(value("authenticate", relay.authenticate));
    block("relay", c)
}

fn spawn(spawn: &config::services::SpawnServiceConfig) -> KdlNode {
    let mut command = vec![entry(path(spawn.program.as_path()))];
    command.extend(spawn.args.iter().map(|a| entry(a.to_str().expect("an argument is text"))));
    let mut c = vec![node("command", command), attach(spawn.attach)];
    c.extend(addresses(&spawn.address));
    with_children(node("spawn", [entry(spawn.name.as_str())]), c)
}

fn attach(attach: config::services::Attach) -> KdlNode {
    use config::services::Attach;
    match attach {
        Attach::Tty => node("attach", [entry("tty")]),
        Attach::Socket => node("attach", [entry("socket")]),
        Attach::Pty { signals } => node("attach", [entry("pty"), prop("signals", signals)]),
    }
}

fn gateway(gateway: &config::services::GatewayServiceConfig) -> KdlNode {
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

fn chat(chat: &config::ChatConfig) -> KdlNode {
    let mut c = addresses(&chat.address);
    c.push(value("welcome", chat.welcome.as_str()));
    c.extend(chat.links.iter().map(|link| {
        let mut l = vec![value("remote", link.remote.to_string())];
        l.extend(link.alias.as_ref().map(|a| value("alias", a.to_string())));
        block("link", l)
    }));
    block("chat", c)
}

fn convers(convers: &config::ConversConfig) -> KdlNode {
    let mut c = addresses(&convers.address);
    c.extend(convers.host.as_ref().map(|h| value("host", h.to_string())));
    c.extend(convers.channels.iter().map(|(name, number)| {
        node("channel", [entry(name.as_str()), entry(KdlValue::Integer((*number).into()))])
    }));
    if !convers.links.is_empty() {
        c.push(node("link", convers.links.iter().map(|id| entry(id.to_string()))));
    }
    block("convers", c)
}

fn heard(heard: &config::services::HeardConfig) -> KdlNode {
    block(
        "heard",
        vec![
            integer("keep", u64::try_from(heard.keep).expect("a count fits")),
            value("every", duration_text(heard.every)),
        ],
    )
}

fn aprs(aprs: &config::AprsConfig) -> KdlNode {
    let mut c = vec![daemon_address(&aprs.address)];
    c.extend(aprs.icon_file.as_deref().map(|f| value("icon_file", f)));
    block("aprs", c)
}

fn beacon(b: &config::services::BeaconConfig) -> KdlNode {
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

fn route(address: &ha::Address) -> String {
    address.elements().iter().rev().map(String::as_str).collect::<Vec<_>>().join(".")
}

fn lifetimes(name: &str, overrides: &[LifetimeOverride]) -> Option<KdlNode> {
    let dashes: Vec<KdlNode> = overrides
        .iter()
        .map(|o| block("-", vec![value("call", o.call.as_str()), integer("days", o.days)]))
        .collect();
    (!dashes.is_empty()).then(|| block(name, dashes))
}

fn mail(mail: &MailConfig) -> KdlNode {
    let mut c = vec![value("data_dir", path(&mail.data_dir))];
    c.extend(mail.otp_keyphrase.as_deref().map(|k| value("otp_keyphrase", k)));
    c.extend(mail.operator.as_ref().map(|o| value("operator", o.to_string())));
    c.push(value("wp_enabled", mail.wp.is_some()));
    c.extend(mail.wp.iter().flat_map(wp_broadcast_to));
    c.push(value("srp", mail.srp));
    let lifetimes_of = &mail.lifetimes;
    c.push(integer("personal_lifetime_days", lifetimes_of.personal));
    c.push(integer("bulletin_lifetime_days", lifetimes_of.bulletin));
    c.push(integer("traffic_lifetime_days", lifetimes_of.traffic));
    c.push(integer("bid_lifetime_days", lifetimes_of.bid));
    c.push(integer("max_age_days", lifetimes_of.max_age));
    c.extend(lifetimes("lifetime_from", &lifetimes_of.from));
    c.extend(lifetimes("lifetime_to", &lifetimes_of.to));
    c.extend(lifetimes("lifetime_at", &lifetimes_of.at));
    c.extend(mail.hierarchical_address.as_ref().map(|a| value("hierarchical_address", route(a))));
    c.push(value("four_char_continents", mail.continents == ha::Continents::FourLetter));
    c.push(value("forward_personal_to_many", mail.forward_personal_to_many));
    c.push(value("sys_messages_to_sysop", mail.sys_messages_to_sysop));
    c.extend(mail.forward_remotes.iter().map(forward_remote));
    c.push(filters(&mail.filters));
    c.push(block(
        "autofwd",
        vec![
            value("enabled", mail.autofwd.enabled),
            duration("reselect_interval", mail.autofwd.reselect_interval),
        ],
    ));
    c.extend(addresses(&mail.address));
    c.extend(listeners(&mail.listeners));
    c.extend(mail.maint.as_ref().map(maint));
    c.extend(mail.beacon.as_ref().map(mail_beacon));
    c.extend(mail.abtp.as_ref().map(|abtp| block("abtp", addresses(&abtp.address))));
    block("bbs", c)
}

fn wp_broadcast_to(wp: &config::WpConfig) -> Vec<KdlNode> {
    wp.broadcast_to.iter().map(|to| value("wp_broadcast_to", to.to_string())).collect()
}

fn listeners(listeners: &config::Listeners) -> Vec<KdlNode> {
    let mut c = Vec::new();
    c.extend(listeners.smtp.as_ref().map(|l| block("smtp", bindings(&l.tcp))));
    c.extend(listeners.pop3.as_ref().map(|l| block("pop3", bindings(&l.tcp))));
    c.extend(listeners.nntp.as_ref().map(|l| block("nntp", bindings(&l.tcp))));
    c.extend(listeners.imap.as_ref().map(|l| block("imap", bindings(&l.tcp))));
    c.extend(listeners.ftp.as_ref().map(ftp));
    c
}

fn ftp(ftp: &config::FtpConfig) -> KdlNode {
    let mut f = bindings(&ftp.tcp);
    let (lo, hi) = ftp.passive_ports;
    f.push(node(
        "passive_ports",
        [entry(KdlValue::Integer(lo.into())), entry(KdlValue::Integer(hi.into()))],
    ));
    block("ftp", f)
}

fn maint(maint: &config::MaintConfig) -> KdlNode {
    let mut m = vec![duration_or_block("interval", maint.interval)];
    m.extend(maint.packet_log_days.map(|days| integer("packet_log_days", days)));
    block("maint", m)
}

fn mail_beacon(beacon: &config::MailBeaconConfig) -> KdlNode {
    let mut b = vec![duration_or_block("every", beacon.every)];
    if !beacon.ports.is_empty() {
        b.push(node("port", beacon.ports.iter().map(|p| entry(p.to_string()))));
    }
    b.push(value("headers", beacon.headers));
    b.push(value("mail_for", beacon.mail_for));
    block("beacon", b)
}

fn filters(f: &config::MailFilterConfig) -> KdlNode {
    let lists = [
        ("rej_from", &f.rej_from),
        ("rej_to", &f.rej_to),
        ("rej_at", &f.rej_at),
        ("rej_bid", &f.rej_bid),
        ("hold_from", &f.hold_from),
        ("hold_to", &f.hold_to),
        ("hold_at", &f.hold_at),
        ("hold_bid", &f.hold_bid),
        ("bad_words", &f.bad_words),
    ];
    let mut c: Vec<KdlNode> =
        lists.into_iter().filter_map(|(name, list)| items(name, list.iter().cloned())).collect();
    c.push(value("filter_wp_bulls", f.filter_wp_bulls));
    c.push(value("dont_check_from_call", f.dont_check_from_call));
    c.push(value("refuse_bulls", f.refuse_bulls));
    c.extend(f.fbb_filters.iter().map(|filter| {
        let action = match filter.action {
            FilterResult::Accept => "A",
            FilterResult::Reject => "R",
            FilterResult::Hold => "H",
        };
        let msg_type = filter.msg_type.map_or('*', crate::types::message::Type::as_char);
        let mut b = vec![value("action", action), value("msg_type", msg_type.to_string())];
        for (name, pattern) in
            [("from", &filter.from), ("at", &filter.at), ("to", &filter.to), ("bid", &filter.bid)]
        {
            b.extend(pattern.as_deref().map(|p| value(name, p)));
        }
        b.extend(filter.min_len.map(|len| integer("min_len", u64::try_from(len).expect("fits"))));
        block("fbb_filter", b)
    }));
    block("filters", c)
}

fn forward_remote(r: &ForwardRemoteConfig) -> KdlNode {
    let mut c = vec![value("id", r.id.to_string())];
    if let ForwardVia::Ax25 { port, via } = &r.via {
        let mut entries = vec![prop("port", port.to_string())];
        if !via.is_empty() {
            entries.push(prop("via", comma_joined(via)));
        }
        c.push(node("ax25", entries));
    }
    c.extend(r.abtp.as_ref().map(|abtp| {
        let mut entries = vec![prop("password", abtp.password.as_str())];
        entries.extend(abtp.id.as_ref().map(|id| prop("id", id.to_string())));
        node("abtp", entries)
    }));
    c.push(value("enabled", r.enabled));
    c.extend(items("to_calls", r.to_calls.iter().map(ToString::to_string)));
    c.extend(items("at_calls", r.at_calls.iter().map(AtCall::to_string)));
    c.extend(items("ha_patterns", r.ha_patterns.iter().cloned()));
    c.extend(items("ha_patterns_personal", r.ha_patterns_personal.iter().cloned()));
    c.push(duration("fwd_interval", r.fwd_interval.unwrap_or(Duration::ZERO)));
    c.extend(
        r.reverse.and_then(|reverse| reverse.interval).map(|d| duration("rev_fwd_interval", d)),
    );
    c.push(value("reverse_flag", r.reverse.is_some()));
    c.push(integer("max_fbb_block_size", u64::try_from(r.max_fbb_block_size).expect("fits")));
    match r.forwarding {
        Forwarding::Fbb { allow_b1, allow_b2 } => {
            c.push(value("allow_b1", allow_b1));
            c.push(value("allow_b2", allow_b2));
        }
        Forwarding::Mbl { ctrl_z } => c.push(node("mbl", [prop("ctrl_z", ctrl_z)])),
    }
    c.push(value("personal_only", r.personal_only));
    c.push(value("send_new", r.send_new));
    c.push(duration("con_timeout", r.con_timeout));
    c.extend(r.hierarchical_address.as_ref().map(|a| value("hierarchical_address", route(a))));
    c.extend(items(
        "fwd_times",
        r.fwd_times.iter().map(|band| {
            format!(
                "{:02}{:02}-{:02}{:02}",
                band.start.hour(),
                band.start.minute(),
                band.end.hour(),
                band.end.minute()
            )
        }),
    ));
    c.extend(items("connect_script", r.connect_script.iter().cloned()));
    block("forward_remote", c)
}

mod tests;
