// SPDX-License-Identifier: ISC

use kdl::{KdlDocument, KdlEntry, KdlEntryFormat, KdlNode, KdlValue};

use crate::config;
use crate::config::services::{Bindings, TcpBinding};

impl config::FingerConfig {
    pub fn stanza(&self) -> String {
        document(vec![finger(self)])
    }
}

pub(super) fn finger(finger: &config::FingerConfig) -> KdlNode {
    block("finger", bindings(&finger.tcp))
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

pub(super) fn quoted(text: &str) -> KdlEntryFormat {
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

pub(super) fn binding(binding: &TcpBinding) -> KdlNode {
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
