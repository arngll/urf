// SPDX-License-Identifier: ISC

use std::time::Duration;

use kdl::{KdlDocument, KdlEntry, KdlEntryFormat, KdlNode, KdlValue};

use crate::config;
use crate::config::lsockemud::{Addressing, Interface, Neighbors, User};
use crate::config::services::{Address, Bindings, Ports, TcpBinding};
use crate::config::{
    AtCall, FilterResult, ForwardRemoteConfig, ForwardVia, Forwarding, LifetimeOverride, MailConfig,
};
use crate::dial::SocketPath;
use crate::types::ha;

const PUBLISHER: &str = "conferences.sock";

impl config::lsockemud::Config {
    pub fn stanza(&self, control: &SocketPath) -> String {
        let mut settings = vec![node("control", [entry("unix"), entry(path(control.path()))])];
        settings.extend(lsockemud(self));
        document(vec![block("lsockemud", settings)])
    }
}

impl config::FingerConfig {
    pub fn stanza(&self) -> String {
        document(vec![finger(self)])
    }
}

impl config::SmtpConfig {
    pub fn stanza(&self) -> String {
        document(vec![smtp(self)])
    }
}

impl config::Pop3Config {
    pub fn stanza(&self) -> String {
        document(vec![pop3(self)])
    }
}

impl config::NntpConfig {
    pub fn stanza(&self) -> String {
        document(vec![nntp(self)])
    }
}

impl config::ImapConfig {
    pub fn stanza(&self) -> String {
        document(vec![imap(self)])
    }
}

impl config::FtpConfig {
    pub fn stanza(&self) -> String {
        document(vec![ftp(self)])
    }
}

impl config::RelayConfig {
    pub fn stanza(&self) -> String {
        document(vec![relay(self)])
    }
}

impl config::Config {
    pub fn chatd_stanza(&self) -> Option<String> {
        let services = self.services.as_ref()?;
        let conferences: Vec<KdlNode> = services
            .chat
            .as_ref()
            .map(chat)
            .into_iter()
            .chain(services.convers.as_ref().map(convers))
            .collect();
        if conferences.is_empty() {
            return None;
        }
        let mut settings = vec![value("id", self.station.id.to_string())];
        settings.extend(self.node_alias().map(|alias| value("alias", alias.to_string())));
        settings.push(value("publisher", path(&self.storage.data_dir.join(PUBLISHER))));
        settings.extend(conferences);
        Some(document(vec![block("chatd", settings)]))
    }
}

pub(super) fn lsockemud(lsockemud: &config::lsockemud::Config) -> Vec<KdlNode> {
    let mut c = vec![
        value("socket", path(&lsockemud.socket)),
        value("allow_routing_updates", lsockemud.allow_routing_updates),
    ];
    c.extend(lsockemud.interfaces.iter().map(interface));
    c.extend(lsockemud.users.iter().map(user));
    c.extend(neighbors(&lsockemud.neighbors));
    c
}

fn interface(interface: &Interface) -> KdlNode {
    let addressing = match &interface.addressing {
        Addressing::Ax25 { port, id } => {
            block("ax25", vec![value("port", port.to_string()), value("id", id.to_string())])
        }
        Addressing::Netrom { id, alias } => {
            let mut n = vec![value("id", id.to_string())];
            n.extend(alias.map(|alias| value("alias", alias.to_string())));
            block("netrom", n)
        }
        Addressing::Rose { address } => block("rose", vec![value("address", address.to_string())]),
    };
    with_children(value("interface", interface.name.to_string()), vec![addressing])
}

fn user(user: &User) -> KdlNode {
    node("user", [entry(KdlValue::Integer(user.uid.as_raw().into())), entry(user.id.to_string())])
}

fn neighbors(neighbors: &Neighbors) -> impl Iterator<Item = KdlNode> {
    neighbors.0.iter().map(|(address, errata)| {
        let neighbor = value("neighbor", address.to_string());
        if errata.is_empty() {
            return neighbor;
        }
        let options = errata.iter().map(|erratum| KdlNode::new(erratum.to_string())).collect();
        with_children(neighbor, vec![block("options", options)])
    })
}

pub(super) fn finger(finger: &config::FingerConfig) -> KdlNode {
    block("finger", bindings(&finger.tcp))
}

pub(super) fn relay(relay: &config::RelayConfig) -> KdlNode {
    let mut c = bindings(&relay.tcp);
    c.push(value("fallback_to_relay", relay.fallback_to_relay));
    c.push(value("authenticate", relay.authenticate));
    block("relay", c)
}

pub(super) fn chat(chat: &config::ChatConfig) -> KdlNode {
    let mut c = addresses(&chat.address);
    c.push(value("welcome", chat.welcome.as_str()));
    c.extend(chat.links.iter().map(|link| {
        let mut l = vec![value("remote", link.remote.to_string())];
        l.extend(link.alias.as_ref().map(|a| value("alias", a.to_string())));
        block("link", l)
    }));
    block("chat", c)
}

pub(super) fn convers(convers: &config::ConversConfig) -> KdlNode {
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

pub(super) fn addresses(list: &[Address]) -> Vec<KdlNode> {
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

impl config::Config {
    pub fn userd_stanza(&self) -> String {
        let storage = self.userd.storage.as_ref().unwrap_or(&self.storage.sqlite_data_dir);
        let settings =
            vec![value("storage", path(storage)), password_hash(&self.station.password_hash)];
        document(vec![block("userd", settings)])
    }
}

impl config::Config {
    pub fn messagesd_stanza(&self) -> String {
        let storage = self.messagesd.storage.as_ref().unwrap_or(&self.storage.sqlite_data_dir);
        let mut settings =
            vec![bare("id", self.station.id.to_string()), bare("storage", path(storage))];
        settings.extend(self.isp.is_some().then(|| value("isp_gateway", true)));
        if let Some(bbs) = self.mail() {
            let prunes_logs = bbs.maint.as_ref().is_some_and(|m| m.packet_log_days.is_some());
            settings.extend(prunes_logs.then(|| bare("packet_logs", path(&self.storage.data_dir))));
            settings.push(mail(&rules(bbs)));
        }
        document(vec![block("messagesd", settings)])
    }
}

impl MailConfig {
    pub fn rfmsgsfwd_stanza(&self, partner: &ForwardRemoteConfig) -> String {
        document(vec![block("rfmsgsfwd", vec![continents(self), forward_remote(partner)])])
    }
}

fn continents(mail: &MailConfig) -> KdlNode {
    value("four_char_continents", mail.continents == ha::Continents::FourLetter)
}

fn rules(bbs: &MailConfig) -> MailConfig {
    MailConfig {
        otp_keyphrase: None,
        operator: None,
        beacon: None,
        address: Vec::new(),
        listeners: config::Listeners::default(),
        abtp: None,
        ..bbs.clone()
    }
}

fn bare(name: &str, text: String) -> KdlNode {
    node(name, [KdlEntry::new(text)])
}

pub(super) fn password_hash(params: &argon2::Params) -> KdlNode {
    block(
        "password_hash",
        vec![
            integer("memory_kib", params.m_cost()),
            integer("passes", params.t_cost()),
            integer("lanes", params.p_cost()),
        ],
    )
}

pub(super) fn document(nodes: Vec<KdlNode>) -> String {
    let mut doc = KdlDocument::new();
    doc.nodes_mut().extend(nodes);
    doc.autoformat();
    doc.to_string()
}

pub(super) fn node(name: &str, entries: impl IntoIterator<Item = KdlEntry>) -> KdlNode {
    let mut node = KdlNode::new(name);
    for entry in entries {
        node.push(entry);
    }
    node
}

pub(super) fn entry(v: impl Into<KdlValue>) -> KdlEntry {
    let v = v.into();
    let mut e = KdlEntry::new(v.clone());
    if let KdlValue::String(text) = &v {
        e.set_format(quoted(text));
    }
    e
}

pub(super) fn prop(name: &str, v: impl Into<KdlValue>) -> KdlEntry {
    let v = v.into();
    let mut e = KdlEntry::new_prop(name, v.clone());
    if let KdlValue::String(text) = &v {
        e.set_format(quoted(text));
    }
    e
}

pub(super) fn comma_joined<T: std::fmt::Display>(list: &[T]) -> String {
    list.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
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

pub(super) fn value(name: &str, v: impl Into<KdlValue>) -> KdlNode {
    node(name, [entry(v)])
}

pub(super) fn integer(name: &str, n: impl Into<i128>) -> KdlNode {
    value(name, KdlValue::Integer(n.into()))
}

pub(super) fn block(name: &str, children: Vec<KdlNode>) -> KdlNode {
    with_children(KdlNode::new(name), children)
}

pub(super) fn with_children(mut node: KdlNode, children: Vec<KdlNode>) -> KdlNode {
    let mut doc = KdlDocument::new();
    doc.nodes_mut().extend(children);
    node.set_children(doc);
    node
}

pub(super) fn path(p: &std::path::Path) -> String {
    p.to_str().expect("a configured path is text").to_owned()
}

pub(super) fn tcp_address(addr: &std::net::SocketAddr) -> KdlNode {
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

pub(super) fn bindings(tcp: &Bindings) -> Vec<KdlNode> {
    tcp.iter().map(binding).collect()
}

fn items(name: &str, texts: impl IntoIterator<Item = String>) -> Option<KdlNode> {
    let dashes: Vec<KdlNode> = texts.into_iter().map(|text| value("-", text)).collect();
    (!dashes.is_empty()).then(|| block(name, dashes))
}

pub(super) fn duration(name: &str, d: Duration) -> KdlNode {
    if d.subsec_nanos() == 0 { integer(name, d.as_secs()) } else { value(name, duration_text(d)) }
}

fn duration_or_block(name: &str, d: Duration) -> KdlNode {
    if d.subsec_nanos() == 0 {
        integer(name, d.as_secs())
    } else {
        block(name, vec![integer("secs", d.as_secs()), integer("nanos", d.subsec_nanos())])
    }
}

pub(super) fn duration_text(d: Duration) -> String {
    format!("PT{}.{:09}S", d.as_secs(), d.subsec_nanos())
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

pub(super) fn mail(mail: &MailConfig) -> KdlNode {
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
    c.push(continents(mail));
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
    c.extend(mail.abtp.as_ref().map(|abtp| block("abtp", addresses(abtp.address()))));
    block("bbs", c)
}

fn wp_broadcast_to(wp: &config::WpConfig) -> Vec<KdlNode> {
    wp.broadcast_to.iter().map(|to| value("wp_broadcast_to", to.to_string())).collect()
}

fn listeners(listeners: &config::Listeners) -> Vec<KdlNode> {
    let mut c = Vec::new();
    c.extend(listeners.smtp.as_ref().map(smtp));
    c.extend(listeners.pop3.as_ref().map(pop3));
    c.extend(listeners.nntp.as_ref().map(nntp));
    c.extend(listeners.imap.as_ref().map(imap));
    c.extend(listeners.ftp.as_ref().map(ftp));
    c
}

fn smtp(smtp: &config::SmtpConfig) -> KdlNode {
    block("smtp", bindings(&smtp.tcp))
}

fn pop3(pop3: &config::Pop3Config) -> KdlNode {
    block("pop3", bindings(&pop3.tcp))
}

fn nntp(nntp: &config::NntpConfig) -> KdlNode {
    block("nntp", bindings(&nntp.tcp))
}

fn imap(imap: &config::ImapConfig) -> KdlNode {
    block("imap", bindings(&imap.tcp))
}

fn ftp(ftp: &config::FtpConfig) -> KdlNode {
    let mut f = bindings(&ftp.tcp);
    let ports = ftp.passive_ports;
    f.push(node(
        "passive_ports",
        [
            entry(KdlValue::Integer(ports.first().get().into())),
            entry(KdlValue::Integer(ports.last().get().into())),
        ],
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
