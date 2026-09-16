// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! The port and heard-station commands, defined in
//! `definitions/ports.kdl`: PORTS renders the protocol engine's port
//! set, empty while no backend is attached, and the MHEARD family
//! reads the heard-stations store.  Radio operations (CQ, UNPROTO,
//! ATTACH) return with the protocol engine.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use std::sync::Arc;

use super::definitions_parser::DefinitionsParser;
use crate::apps::command;
use crate::apps::command::definitions::{Definitions, Diagnostic, Invocation, Value};
use crate::apps::command::eval::{Evaluated, Operation};
use crate::apps::commands;
use crate::apps::format::ResponseFormat;
use crate::core::transport::Connector;
use crate::types::port;

/// The port and heard-station commands, as definitions.
pub(crate) const DEFINITIONS: &str = include_str!("definitions/ports.kdl");

/// The PORTS listing: one line per port the engine offers, or a word
/// on why there are none.
fn ports_listing(
    ports: &std::collections::BTreeMap<port::Num, crate::core::transport::Port>,
) -> String {
    if ports.is_empty() {
        return "No ports — protocol engine not attached\n".to_string();
    }
    let mut out = String::from("Ports:\n");
    for p in ports.values() {
        let station = p.station.as_ref().map_or_else(|| "-".to_string(), ToString::to_string);
        out.push_str(&format!(
            "{:>3} {:<8} {:<9} {}:{}\n",
            p.num, p.name, station, p.modem, p.channel
        ));
    }
    out
}

/// The port a heard-list command was given, when it was.
fn port_of(bound: &Invocation<'_>) -> Option<port::Num> {
    match bound.params.first() {
        Some(Value::Int(n)) => port::Num::new(u16::try_from(*n).ok()?),
        _ => None,
    }
}

fn text(text: String) -> Result<Evaluated, Diagnostic> {
    Ok(Evaluated::value(Value::Text(text)))
}

/// A heard list with its time zone and verbosity, over the store.
fn heard(
    mheard: &crate::store::mheard::Handle,
    tz: fn() -> jiff::tz::TimeZone,
    verbose: bool,
) -> Operation {
    let mheard = mheard.clone();
    Operation::sync(move |bound, _| {
        let entries = commands::cmd_mheard_ext(&mheard, port_of(bound));
        text(command::MheardExtDisplay { entries, tz: tz(), verbose }.format())
    })
}

fn utc() -> jiff::tz::TimeZone {
    jiff::tz::TimeZone::UTC
}

fn local() -> jiff::tz::TimeZone {
    jiff::tz::TimeZone::system()
}

/// The definitions parser for PORTS and the MHEARD family.
pub(crate) fn parser(
    connector: Arc<dyn Connector>,
    mheard: crate::store::mheard::Handle,
) -> DefinitionsParser {
    let store = mheard.clone();
    DefinitionsParser::new(
        Definitions::parse(DEFINITIONS).expect("the port definitions are checked by their test"),
    )
    .on("PORTS", Operation::sync(move |_, _| text(ports_listing(&connector.ports()))))
    .on("MHEARD", Operation::sync(move |_, _| text(commands::cmd_mheard(&store).format())))
    .on("MHU", heard(&mheard, utc, false))
    .on("MHL", heard(&mheard, local, false))
    .on("MHV", heard(&mheard, local, true))
    .on("MHUV", heard(&mheard, utc, true))
    .on("MHLV", heard(&mheard, local, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::node::command::CommandStack;
    use crate::apps::node::text_ui::Response;
    use crate::apps::session::State;
    use crate::types::station;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), false, id)
    }

    fn ports_stack() -> CommandStack {
        let (shared, cancel) = crate::apps::test_helpers::spawn_station();
        std::mem::forget(cancel);
        let mheard = crate::apps::test_helpers::make_mheard();
        CommandStack::new(vec![Box::new(parser(shared.connector.clone(), mheard))])
    }

    #[test]
    fn ports_lists_each_port_with_its_name_callsign_modem_and_channel() {
        let port = |num: u16, name: &str, station: Option<&str>, modem: &str, channel: &str| {
            (
                port::Num::new(num).unwrap(),
                crate::core::transport::Port {
                    num: port::Num::new(num).unwrap(),
                    name: name.into(),
                    station: station.map(|s| station::Id::parse(s).unwrap()),
                    modem: modem.into(),
                    channel: channel.into(),
                },
            )
        };
        let ports = std::collections::BTreeMap::from([
            port(1, "vhf0", Some("KZ2X-3"), "tw", "vhf0"),
            port(2, "vhf1", Some("KZ2X"), "tw", "vhf1"),
            port(3, "udp0", None, "udp", "udp0"),
        ]);
        assert_eq!(
            ports_listing(&ports),
            "Ports:\n  1 vhf0     KZ2X-3    tw:vhf0\n  2 vhf1     KZ2X      tw:vhf1\n  3 udp0     -         udp:udp0\n"
        );
        assert_eq!(
            ports_listing(&std::collections::BTreeMap::new()),
            "No ports — protocol engine not attached\n"
        );
    }

    #[test]
    fn the_definitions_name_ports_and_the_mheard_family() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["PORTS", "MHEARD", "MHU", "MHL", "MHV", "MHUV", "MHLV"]);
        assert_eq!(defs.command("p").unwrap().name, "PORTS");
        assert_eq!(defs.command("mh").unwrap().name, "MHEARD");
        assert_eq!(defs.command("mhuv").unwrap().usage(), "MHUV [port]");
        assert!(defs.command("mhx").is_none());
        assert!(defs.help().iter().all(|e| e.category == "Ports"));
    }

    #[tokio::test]
    async fn ports_and_the_heard_lists_are_worth_their_text() {
        let mut stack = ports_stack();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch(&[], "ports", &mut state).await,
            vec![
                Response::Output("No ports — protocol engine not attached\n".into()),
                Response::Prompt
            ]
        );
        let empty = commands::cmd_mheard(&crate::apps::test_helpers::make_mheard()).format();
        assert_eq!(
            stack.dispatch(&[], "mh", &mut state).await,
            vec![Response::Output(empty), Response::Prompt]
        );
        for line in ["mhu", "mhl 1", "mhv", "mhuv 2", "mhlv"] {
            let responses = stack.dispatch(&[], line, &mut state).await;
            assert!(
                matches!(&responses[..], [Response::Output(text), Response::Prompt] if text.ends_with('\n')),
                "{line}: {responses:?}"
            );
        }
        assert_eq!(
            stack.dispatch(&[], "mhu x", &mut state).await,
            vec![
                Response::Output("*** MHU: port takes an integer, not \"x\"\n".into()),
                Response::Prompt
            ]
        );
        assert_eq!(
            stack.dispatch(&[], "mhu 0", &mut state).await,
            vec![
                Response::Output("*** MHU: port takes 1..65535, not \"0\"\n".into()),
                Response::Prompt
            ]
        );
    }
}
