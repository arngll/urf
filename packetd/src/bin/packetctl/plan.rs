// SPDX-License-Identifier: ISC

use std::fmt::Write;

use packet_api::v1;
use v1::route_add_request::Protocol as Add;
use v1::route_remove_request::Protocol as Remove;

pub(crate) fn stale(tables: &v1::RouteStatReply, wanted: &[Add]) -> Vec<Remove> {
    let wanted_netrom = |n: &v1::netrom::Neighbour| {
        wanted
            .iter()
            .any(|w| matches!(w, Add::Netrom(r) if r.neighbour == n.node && r.port == n.port))
    };
    let netrom = tables.neighbours.iter().filter(|n| n.locked && !wanted_netrom(n)).map(|n| {
        Remove::Netrom(v1::netrom::Route {
            neighbour: n.node.clone(),
            port: n.port.clone(),
            quality: n.quality,
            inp3: n.inp3,
        })
    });
    let rose = tables
        .rose
        .iter()
        .filter(|r| !wanted.iter().any(|w| matches!(w, Add::Rose(want) if want == *r)))
        .map(|r| Remove::Rose(r.clone()));
    netrom.chain(rose).collect()
}

pub(crate) fn call(address: Option<&v1::ax25::Address>) -> String {
    match address {
        Some(a) if a.ssid == 0 => a.callsign.clone(),
        Some(a) => format!("{}-{}", a.callsign, a.ssid),
        None => "?".to_owned(),
    }
}

fn x121(address: Option<&v1::rose::Address>) -> String {
    address.map_or_else(|| "?".to_owned(), |a| format!("{}-{}", a.dnic, a.number))
}

fn prefix(route: &v1::rose::Route) -> String {
    let digits =
        route.prefix.as_ref().map(|a| format!("{}{}", a.dnic, a.number)).unwrap_or_default();
    let shown = usize::try_from(route.digits).unwrap_or(0).max(1);
    digits.chars().take(shown).collect()
}

fn identity(identity: &v1::ConfigureRequest, out: &mut String) {
    if let Some(node) = &identity.netrom {
        let _ = write!(out, "netrom node {}", call(node.callsign.as_ref()));
        if let Some(alias) = &node.alias {
            let _ = write!(out, " alias {}", alias.alias);
        }
        out.push('\n');
    }
    if let Some(node) = &identity.rose {
        let _ = write!(out, "rose node {} at", call(node.callsign.as_ref()));
        for address in &node.addresses {
            let _ = write!(out, " {}", x121(Some(address)));
        }
        out.push('\n');
    }
    if let Some(arngll) = &identity.arngll {
        let _ = writeln!(out, "arngll {}", arngll.address);
    }
    for port in &identity.ports {
        let _ = write!(out, "port {}", port.port);
        if let Some(callsign) = &port.callsign {
            let _ = write!(out, " callsign {}", call(Some(callsign)));
        }
        if !port.digipeat.is_empty() {
            out.push_str(" digipeat");
            for alias in &port.digipeat {
                let _ = write!(out, " {}", call(Some(alias)));
            }
        }
        out.push('\n');
    }
}

pub(crate) fn netrom_route(r: &v1::netrom::Route) -> String {
    let inp3 = if r.inp3 { " inp3" } else { "" };
    format!(
        "netrom route {} port {} quality {}{inp3}",
        call(r.neighbour.as_ref()),
        r.port,
        r.quality
    )
}

pub(crate) fn rose_route(r: &v1::rose::Route) -> String {
    format!(
        "rose route {} mask {} via {} port {}",
        prefix(r),
        r.digits,
        call(r.neighbour.as_ref()),
        r.port
    )
}

pub(crate) fn describe(sent: &v1::ConfigureRequest, routes: &[Add]) -> String {
    let mut out = String::new();
    identity(sent, &mut out);
    for route in routes {
        let line = match route {
            Add::Netrom(r) => netrom_route(r),
            Add::Rose(r) => rose_route(r),
        };
        out.push_str(&line);
        out.push('\n');
    }
    out
}

pub(crate) fn tables(tables: &v1::RouteStatReply) -> String {
    let mut out = String::new();
    for d in &tables.destinations {
        let alias = d.alias.as_ref().map_or("", |a| a.alias.as_str());
        let _ = writeln!(
            out,
            "netrom destination {} {alias} via {} port {} quality {}",
            call(d.node.as_ref()),
            call(d.neighbour.as_ref()),
            d.port,
            d.quality
        );
    }
    for n in &tables.neighbours {
        let locked = if n.locked { " locked" } else { "" };
        let inp3 = if n.inp3 { " inp3" } else { "" };
        let _ = writeln!(
            out,
            "netrom neighbour {} port {} quality {}{locked}{inp3}",
            call(n.node.as_ref()),
            n.port,
            n.quality
        );
    }
    for r in &tables.rose {
        let _ = writeln!(out, "{}", rose_route(r));
    }
    out
}

pub(crate) fn configured(reply: &v1::ConfigureReply) -> String {
    let mut out = format!("generation {}\n", reply.generation);
    if let Some(sent) = &reply.identity {
        identity(sent, &mut out);
    }
    out
}
