// SPDX-License-Identifier: ISC

use kdl::{KdlDocument, KdlEntry, KdlEntryFormat, KdlNode, KdlValue};

use crate::config;
use crate::config::services::{Address, Bindings, Ports, TcpBinding};

const PUBLISHER: &str = "conferences.sock";

impl config::FingerConfig {
    pub fn stanza(&self) -> String {
        document(vec![finger(self)])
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

pub(super) fn finger(finger: &config::FingerConfig) -> KdlNode {
    block("finger", bindings(&finger.tcp))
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
