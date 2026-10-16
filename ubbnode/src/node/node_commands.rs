// SPDX-License-Identifier: ISC

//! The session's own commands, `definitions/node.kdl` bound to
//! NodeCommands: leaving (BYE, QUIT), the session's settings (LISTEN,
//! PACLEN, IDLETIME), what the node knows about itself (VERSION, DATE,
//! USERS, INFO, STATS, DUMP, TELSTATUS, LINKED), and CONNECT.
//!
//! Design: [command-definitions](/docs/ubbnode/design/command-definitions.md)

use crate::definitions::Binding;
use jiff::Timestamp;
use std::num::NonZeroU16;
use std::sync::LazyLock;

use super::connect::Target;
use crate::command::eval::Commands;
use crate::command::eval::Control;
use crate::command::eval::Evaluated;
use crate::command::format::ResponseFormat;
use crate::commands;
use crate::definitions::Diagnostic;
use crate::definitions::Invocation;
use crate::definitions::Value;
use crate::definitions::ValueType;
use crate::definitions::bind::Bound;
use crate::definitions::bind::Reads;
use crate::definitions::bind::Signature;
use crate::session::IdleLimit;
use crate::session::PortSet;
use crate::session::State;
use crate::session::mode::Next;
use async_trait::async_trait;
use urf::sessions::SessionsView;
use urf::transport::Endpoint;
use urf::types::port;
use urf::types::station;

/// The session's own commands, as definitions.
pub(crate) const DEFINITIONS: &str = include_str!("definitions/node.kdl");

/// The definitions, parsed once for the binary.
pub(crate) fn definitions() -> &'static Binding<NodeCommands> {
    static PARSED: LazyLock<Binding<NodeCommands>> =
        LazyLock::new(|| Binding::compiled_in(DEFINITIONS));
    &PARSED
}

/// What the session's commands run against.
pub(crate) struct NodeHandles {
    pub clock: urf::types::time::Clock,
    pub packet: std::sync::Arc<urf::packet::Protocol>,
    pub my_id: station::Id,
    pub my_alias: Option<urf::types::netrom::Alias>,
    pub config: std::sync::Arc<urf::config::Config>,
    pub monitor_log: urf::monitor::MonitorLog,
    pub started_at: Timestamp,
    pub sessions: SessionsView,
    pub mheard: urf::store::mheard::Handle,
    pub station: Option<urf::station::sessions::Sessions>,
}

/// What the session does, one variant per operation its definitions bind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NodeCommands {
    Bye,
    /// LISTEN: show the ports, or set them; OFF is no ports.
    Listen {
        ports: Option<PortSet>,
    },
    Paclen {
        length: Option<NonZeroU16>,
    },
    IdleTime {
        limit: Option<IdleLimit>,
    },
    Connect(Target),
    Version,
    Date,
    Users,
    Info,
    Stats,
    Dump,
    Linked,
}

const SIGNATURES: &[Signature] = &[
    Signature { operation: "bye", params: &[], quals: &[] },
    Signature {
        operation: "listen",
        params: &[Reads::optional("port", ValueType::Word)],
        quals: &[],
    },
    Signature {
        operation: "paclen",
        params: &[Reads::optional("length", ValueType::Int)],
        quals: &[],
    },
    Signature {
        operation: "idletime",
        params: &[Reads::optional("seconds", ValueType::Int)],
        quals: &[],
    },
    Signature {
        operation: "connect",
        params: &[Reads::optional("target", ValueType::Text)],
        quals: &[],
    },
    Signature { operation: "version", params: &[], quals: &[] },
    Signature { operation: "date", params: &[], quals: &[] },
    Signature { operation: "users", params: &[], quals: &[] },
    Signature { operation: "info", params: &[], quals: &[] },
    Signature { operation: "stats", params: &[], quals: &[] },
    Signature { operation: "dump", params: &[], quals: &[] },
    Signature { operation: "linked", params: &[], quals: &[] },
];

fn shown<T: ResponseFormat>(data: &T) -> Result<Evaluated, Diagnostic> {
    Ok(Evaluated::text(data.format()))
}

/// LISTEN's words: OFF, or the ports to listen on, as a mask.
fn listen_ports(bound: &Invocation<'_>) -> Result<Option<PortSet>, Diagnostic> {
    let words = bound.params_from("port")?;
    if words.is_empty() {
        return Ok(None);
    }
    let mut ports = PortSet::default();
    for word in words.iter().map(ToString::to_string) {
        for word in word.split(',').filter(|w| !w.is_empty()) {
            if word.eq_ignore_ascii_case("off") || word == "0" {
                return Ok(Some(PortSet::default()));
            }
            ports = word.parse::<port::Num>().ok().and_then(|port| ports.with(port)).ok_or_else(
                || Diagnostic::Malformed {
                    verb: "LISTEN".to_owned(),
                    what: format!("{word} is not a port (1-16) or OFF"),
                },
            )?;
        }
    }
    Ok(Some(ports))
}

fn paclen_of(bound: &Invocation<'_>) -> Result<Option<NonZeroU16>, Diagnostic> {
    u16_of(bound, "length")?
        .map(|n| {
            NonZeroU16::new(n).filter(|n| n.get() <= 256).ok_or_else(|| Diagnostic::BadValue {
                verb: bound.verb.name.clone(),
                place: "length".to_owned(),
                expected: "1..256".to_owned(),
                got: n.to_string(),
            })
        })
        .transpose()
}

/// Whether this station answers at `dst`, by one of its services'
/// addresses or by the node's own.
///
/// A call placed to one of them is a call to ourselves, and belongs on
/// packetd's loopback rather than on the air or in the router.
fn answers_here(handles: &NodeHandles, dst: &station::Id) -> bool {
    urf::session::Destinations::from_config(&handles.config)
        .is_ok_and(|answering| answering.answers_at(dst))
}

fn calling_as(handles: &NodeHandles, state: &State) -> station::Id {
    crate::session::calling_as(
        state.session_key().and_then(|key| handles.sessions.origin(key)),
        &state.id,
        &handles.my_id,
        handles.config.node_ax25_callsign(),
    )
}

fn u16_of(bound: &Invocation<'_>, name: &str) -> Result<Option<u16>, Diagnostic> {
    bound
        .int_opt(name)?
        .map(|n| {
            u16::try_from(n).map_err(|_| Diagnostic::BadValue {
                verb: bound.verb.name.clone(),
                place: name.to_owned(),
                expected: "0..65535".to_owned(),
                got: n.to_string(),
            })
        })
        .transpose()
}

impl NodeCommands {
    async fn perform(
        self,
        handles: &NodeHandles,
        state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::Bye => Ok(Evaluated::then(Control::Exit)),
            Self::Listen { ports: None } => Ok(Evaluated::text(state.listen_status())),
            Self::Listen { ports: Some(ports) } => Ok(Evaluated::text(state.apply_listen(ports))),
            Self::Paclen { length: None } => Ok(Evaluated::text(match state.paclen.get() {
                Some(length) => format!("Paclen: {length}\n"),
                None => "Paclen: default\n".to_owned(),
            })),
            Self::Paclen { length: Some(n) } => Ok(Evaluated::text(state.apply_paclen(n))),
            Self::IdleTime { limit: None } => Ok(Evaluated::text(format!(
                "Idle timeout: {} seconds\n",
                state.idle_timeout.as_secs()
            ))),
            Self::IdleTime { limit: Some(limit) } => {
                Ok(Evaluated::text(state.apply_idletime(limit)))
            }
            Self::Connect(target) => {
                if !state.proven.may_transmit() {
                    return Ok(Evaluated::text(
                        "*** CONNECT: prove your callsign here before transmitting\n".to_owned(),
                    ));
                }
                let endpoint = match target {
                    // An address this station answers at is reached
                    // here, whatever protocol would otherwise route
                    // it: naming no port leaves packetd to serve
                    // it over the loopback, which is what a call to
                    // ourselves is.  A NET/ROM circuit would not do —
                    // packetd offers one only to a NET/ROM
                    // listener, and most of what a station answers
                    // for listens on AX.25.
                    Target::Netrom { dst } if answers_here(handles, &dst) => Endpoint::Ax25 {
                        port: None,
                        dst,
                        via: Vec::new(),
                        src: calling_as(handles, state),
                    },
                    Target::Netrom { dst } => Endpoint::Netrom { dst, user: state.id },
                    Target::Ax25 { port, dst, via } => {
                        let ports = handles.packet.ports();
                        let Some(port) = urf::transport::named(&ports, port) else {
                            return Ok(Evaluated::text(format!(
                                "*** CONNECT: there is no port {port}\n"
                            )));
                        };
                        Endpoint::Ax25 {
                            port: Some(port.to_owned()),
                            dst,
                            via,
                            src: calling_as(handles, state),
                        }
                    }
                    Target::Rose { dst, called } => Endpoint::Rose { dst, user: state.id, called },
                };
                Ok(Evaluated {
                    value: Some(Value::Text(format!("Connecting to {endpoint}...\n"))),
                    control: Control::Transition(Next::Call(endpoint)),
                })
            }
            Self::Version => Ok(Evaluated::text(commands::cmd_version("unode"))),
            Self::Date => {
                Ok(Evaluated::text(format!("{}\n", commands::cmd_date(handles.clock.now()))))
            }
            Self::Users => match handles.station.clone() {
                Some(mut station) => match station.list().await {
                    Ok(listed) => shown(&commands::station_users(&listed, jiff::Timestamp::now())),
                    Err(e) => Ok(Evaluated::text(format!("*** USERS: {e}\n"))),
                },
                None => shown(&commands::query_users(&handles.sessions)),
            },
            Self::Info => shown(&commands::cmd_info(
                &handles.my_id,
                handles.my_alias.as_ref(),
                &handles.config.station.info,
                &handles.sessions,
            )),
            Self::Stats => {
                let up = handles.clock.now().duration_since(handles.started_at);
                let engine = urf::packet::Attachment::from(handles.packet.status().await.as_ref());
                shown(&commands::cmd_stats(
                    up.max(jiff::SignedDuration::ZERO),
                    &handles.sessions,
                    engine,
                ))
            }
            Self::Dump => shown(&commands::cmd_dump(
                &handles.my_id,
                handles.my_alias.as_ref(),
                &handles.monitor_log,
                &handles.sessions,
                &handles.mheard,
                urf::packet::Attachment::from(handles.packet.status().await.as_ref()),
            )),
            Self::Linked => shown(&commands::cmd_linked(&handles.sessions)),
        }
    }
}

impl Bound for NodeCommands {
    const NAME: &'static str = "NodeCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        Ok(match operation {
            "bye" => Self::Bye,
            "listen" => Self::Listen { ports: listen_ports(bound)? },
            "paclen" => Self::Paclen { length: paclen_of(bound)? },
            "idletime" => Self::IdleTime {
                limit: u16_of(bound, "seconds")?.map(|seconds| match seconds {
                    0 => IdleLimit::Default,
                    n => IdleLimit::After(std::time::Duration::from_secs(n.into())),
                }),
            },
            "connect" => {
                Self::Connect(Target::parse(&bound.text_opt("target")?.unwrap_or_default())?)
            }
            "version" => Self::Version,
            "date" => Self::Date,
            "users" => Self::Users,
            "info" => Self::Info,
            "stats" => Self::Stats,
            "dump" => Self::Dump,
            "linked" => Self::Linked,
            other => return Err(Diagnostic::Unknown(other.to_owned())),
        })
    }
}

#[async_trait]
impl Commands for NodeCommands {
    type Context = NodeHandles;

    async fn run(
        self,
        context: &mut Self::Context,
        state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        self.perform(context, state).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ports(list: &[u16]) -> PortSet {
        list.iter()
            .try_fold(PortSet::default(), |set, &n| set.with(port::Num::new(n).unwrap()))
            .unwrap()
    }
    use crate::command::definitions_parser::DefinitionsParser;
    use crate::command::stack::CommandStack;
    use crate::definitions::Definitions;
    use crate::node::text_ui::Response;
    use crate::session::Proven;
    use urf::sessions::Origin;
    use urf::transport::Protocol;
    use urf::types::port;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id, Proven::Nothing, id)
    }

    fn handles_with(config: urf::config::Config) -> NodeHandles {
        let (ts, cancel) = crate::test_helpers::spawn_station_with_config(config);
        std::mem::forget(cancel);
        NodeHandles {
            clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
            packet: std::sync::Arc::new(urf::test_util::Double::offering().protocol()),
            my_id: ts.my_id,
            my_alias: ts.my_alias,
            config: std::sync::Arc::clone(&ts.config),
            monitor_log: ts.monitor_log.clone(),
            started_at: jiff::Timestamp::constant(1_699_996_339, 0),
            sessions: ts.sessions.view(),
            mheard: crate::test_helpers::make_mheard(),
            station: None,
        }
    }

    fn stack_with(config: urf::config::Config) -> CommandStack {
        let parser = DefinitionsParser::<NodeCommands>::new(
            Binding::compiled_in(DEFINITIONS),
            handles_with(config),
        );
        CommandStack::new(vec![Box::new(parser)])
    }

    fn session_stack() -> CommandStack {
        stack_with(urf::test_util::test_config())
    }

    async fn say(stack: &mut CommandStack, state: &mut State, line: &str) -> Vec<Response> {
        stack.dispatch(line, state).await
    }

    #[test]
    fn the_definitions_are_held_to_the_command_set() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        assert_eq!(defs.binds(), Some("NodeCommands"));
        assert_eq!(defs.aligned_with(NodeCommands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "BYE", "QUIT", "EXIT", "LISTEN", "PACLEN", "IDLETIME", "CONNECT", "VERSION",
                "DATE", "USERS", "INFO", "STATS", "DUMP", "LINKED"
            ]
        );
        assert_eq!(defs.command("q").unwrap().bind, "bye");
        assert_eq!(defs.abbrev("nc"), Some("connect"));
        assert_eq!(defs.command("c").unwrap().usage(), "C[ONNECT] [target]");
        assert_eq!(defs.command("lis").unwrap().usage(), "LIS[TEN] [port...]");
        assert!(defs.command("l").is_none(), "L is no session command");
        let help = defs.help();
        let connect = help.iter().find(|e| e.command == "C[ONNECT]").unwrap();
        assert_eq!(
            (connect.category.as_ref(), connect.description.as_ref()),
            ("Session", "Connect to a station or X.121 address")
        );
    }

    #[test]
    fn a_call_binds_to_its_typed_command() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        let bound = |line: &str| {
            let bound = defs.resolve(line).unwrap();
            NodeCommands::bind(&bound.verb.bind, &bound)
        };
        assert_eq!(bound("q").unwrap(), NodeCommands::Bye);
        assert_eq!(bound("listen").unwrap(), NodeCommands::Listen { ports: None });
        assert_eq!(
            bound("listen 1,3 5").unwrap(),
            NodeCommands::Listen { ports: Some(ports(&[1, 3, 5])) }
        );
        assert_eq!(
            bound("listen off").unwrap(),
            NodeCommands::Listen { ports: Some(PortSet::default()) }
        );
        assert_eq!(
            bound("listen 17").unwrap_err().to_string(),
            "*** LISTEN: 17 is not a port (1-16) or OFF"
        );
        assert_eq!(
            bound("pac 128").unwrap(),
            NodeCommands::Paclen { length: NonZeroU16::new(128) }
        );
        assert_eq!(bound("idle").unwrap(), NodeCommands::IdleTime { limit: None });
        assert_eq!(
            bound("idle 0").unwrap(),
            NodeCommands::IdleTime { limit: Some(IdleLimit::Default) }
        );
        assert_eq!(
            bound("idle 60").unwrap(),
            NodeCommands::IdleTime {
                limit: Some(IdleLimit::After(std::time::Duration::from_secs(60)))
            }
        );
        assert_eq!(
            bound("nc 1 vk2dot").unwrap(),
            NodeCommands::Connect(Target::Ax25 {
                port: port::Num::new(1).unwrap(),
                dst: station::Id::parse("VK2DOT").unwrap(),
                via: vec![]
            })
        );
        assert_eq!(
            bound("c").unwrap_err().to_string(),
            format!("*** Usage: {}", crate::node::connect::USAGE)
        );
    }

    #[tokio::test]
    async fn bye_and_quit_exit() {
        let mut stack = session_stack();
        let mut state = test_state();
        assert_eq!(say(&mut stack, &mut state, "bye").await, vec![Response::Disconnect]);
        assert_eq!(say(&mut stack, &mut state, "Q").await, vec![Response::Disconnect]);
    }

    #[tokio::test]
    async fn telstatus_is_not_a_node_command() {
        let mut stack = session_stack();
        let mut state = test_state();
        assert_eq!(
            say(&mut stack, &mut state, "telstatus").await,
            vec![Response::Output("*** Unknown command: telstatus\n".into())]
        );
    }

    #[tokio::test]
    async fn stats_and_dump_say_what_the_protocol_engine_is_serving() {
        use urf::transport::ListenerStatus;
        use urf::transport::Protocol;
        use urf::transport::Status;
        let listening = ListenerStatus {
            protocol: Protocol::Netrom,
            address: None,
            ports: Vec::new(),
            backlog: 0,
            pending: 0,
        };
        let mut handles = handles_with(urf::test_util::test_config());
        handles.packet = std::sync::Arc::new(
            urf::test_util::Double {
                status: Some(Status { listeners: vec![listening], circuits: Vec::new() }),
                ..urf::test_util::Double::offering()
            }
            .protocol(),
        );
        let parser =
            DefinitionsParser::<NodeCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
        let mut stack = CommandStack::new(vec![Box::new(parser)]);
        let mut state = test_state();

        assert_eq!(
            say(&mut stack, &mut state, "stats").await,
            vec![Response::Output(
                "Uptime: 1h 1m 1s\nSessions: 0\npacketd: attached: 1 listener(s), 0 circuit(s)\n"
                    .into()
            )]
        );
        assert_eq!(
            say(&mut stack, &mut state, "dump").await,
            vec![Response::Output(
                "=== Node State Dump ===\nCall: N7LEM\nSessions: 0\nMonitorLog: 0\nMHeard: 0\npacketd: attached: 1 listener(s), 0 circuit(s)\n\n--- Active Sessions ---\n".into()
            )]
        );
    }

    #[tokio::test]
    async fn the_information_commands_are_worth_their_text() {
        let mut stack = session_stack();
        let mut state = test_state();
        assert_eq!(
            say(&mut stack, &mut state, "version").await,
            vec![Response::Output(format!("unode {}\n", env!("CARGO_PKG_VERSION")))]
        );
        assert_eq!(
            say(&mut stack, &mut state, "date").await,
            vec![Response::Output("14 Nov 2023 22:13:20 UTC\n".into())]
        );
        assert_eq!(
            say(&mut stack, &mut state, "stats").await,
            vec![Response::Output("Uptime: 1h 1m 1s\nSessions: 0\npacketd: not attached\n".into())]
        );
        for line in ["users", "info", "dump", "linked"] {
            let responses = say(&mut stack, &mut state, line).await;
            assert!(
                matches!(&responses[..], [Response::Output(text)] if text.ends_with('\n') && !text.ends_with("\n\n")),
                "{line}: {responses:?}"
            );
        }
        assert_eq!(
            say(&mut stack, &mut state, "version x").await,
            vec![Response::Output("*** Usage: V[ERSION]\n".into())]
        );
    }

    #[tokio::test]
    async fn the_session_settings_are_shown_and_set() {
        let mut stack = session_stack();
        let mut state = test_state();
        assert_eq!(
            say(&mut stack, &mut state, "paclen").await,
            vec![Response::Output("Paclen: default\n".into())]
        );
        assert_eq!(
            say(&mut stack, &mut state, "pac 128").await,
            vec![Response::Output("Paclen: 128\n".into())]
        );
        assert_eq!(state.paclen.get(), NonZeroU16::new(128));
        assert_eq!(
            say(&mut stack, &mut state, "paclen x").await,
            vec![Response::Output("*** PACLEN: length takes an integer, not \"x\"\n".into())]
        );
        assert_eq!(
            say(&mut stack, &mut state, "idle 60").await,
            vec![Response::Output("Idle timeout: 60 seconds\n".into())]
        );
        assert_eq!(state.idle_timeout, std::time::Duration::from_secs(60));
        assert_eq!(
            say(&mut stack, &mut state, "listen 1,3 5").await,
            vec![Response::Output("Listen mode ON for port(s): 1, 3, 5\n".into())]
        );
        assert_eq!(state.listen, ports(&[1, 3, 5]));
        assert_eq!(
            say(&mut stack, &mut state, "listen").await,
            vec![Response::Output("Listen mode ON for port(s): 1, 3, 5\n".into())]
        );
        assert_eq!(
            say(&mut stack, &mut state, "listen off").await,
            vec![Response::Output("Listen mode OFF\n".into())]
        );
    }

    #[tokio::test]
    async fn connect_names_where_it_goes_and_leaves_for_it() {
        let mut stack = session_stack();
        let mut state = test_state();
        let n7lem = station::Id::parse("N7LEM").unwrap();
        let vk2dot = station::Id::parse("VK2DOT").unwrap();
        assert_eq!(
            say(&mut stack, &mut state, "connect VK2DOT").await,
            vec![
                Response::Output("Connecting to VK2DOT...\n".into()),
                Response::Transition(Next::Call(Endpoint::Netrom { dst: vk2dot, user: n7lem }))
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "C 2043651001 N0CALL").await,
            vec![
                Response::Output("Connecting to N0CALL at 2043651001...\n".into()),
                Response::Transition(Next::Call(Endpoint::Rose {
                    dst: urf::types::rose::Address::parse("2043651001").unwrap(),
                    user: n7lem,
                    called: Some(station::Id::parse("N0CALL").unwrap()),
                }))
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "c 70000 N0CALL").await,
            vec![Response::Output(
                "*** CONNECT: 70000 is not a port (1-65535) or an X.121 address (10 digits)\n"
                    .into()
            )]
        );
    }

    /// A connect to an address this station answers at goes to the
    /// loopback, not out.
    ///
    /// It used to be a NET/ROM circuit like any other bare callsign,
    /// which packetd refused as "no route": a station's own
    /// addresses are not in the routing table, and a NET/ROM circuit
    /// is offered only to a NET/ROM listener anyway.
    #[tokio::test]
    async fn a_connect_to_an_address_we_answer_at_names_no_port() {
        use urf::sessions::SessionRecord;
        let id = |s: &str| station::Id::parse(s).unwrap();
        let mut config = urf::test_util::test_config();
        // A service of ours on its own SSID, as a spawn or an
        // attached daemon has.
        config.services.get_or_insert_with(Default::default).spawn =
            vec![urf::config::services::SpawnServiceConfig {
                attach: urf::config::services::Attach::Tty,
                name: urf::config::services::Name::parse("TTYLINK").unwrap(),
                program: urf::config::services::Program::parse("/nonexistent").unwrap(),
                args: Vec::new(),
                address: vec![urf::config::services::Address::Ax25 {
                    id: id("N7LEM-4"),
                    ports: urf::config::services::Ports::Every,
                }],
            }];
        let (ts, cancel) = crate::test_helpers::spawn_station_with_config(config);
        std::mem::forget(cancel);
        let handles = NodeHandles {
            clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
            packet: std::sync::Arc::new(urf::test_util::Double::offering().protocol()),
            my_id: ts.my_id,
            my_alias: ts.my_alias,
            config: std::sync::Arc::clone(&ts.config),
            monitor_log: ts.monitor_log.clone(),
            started_at: jiff::Timestamp::constant(1_699_996_339, 0),
            sessions: ts.sessions.view(),
            mheard: crate::test_helpers::make_mheard(),
            station: None,
        };
        let parser =
            DefinitionsParser::<NodeCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
        let mut stack = CommandStack::new(vec![Box::new(parser)]);
        let record = SessionRecord::new(
            id("N7LEM"),
            id("N7LEM"),
            Origin::Terminal,
            std::time::Instant::now(),
        );
        let key = ts.sessions.insert(record);
        let mut state = State::from_key(
            id("N7LEM"),
            crate::session::Proven::Sysop,
            id("N7LEM"),
            key,
            &ts.sessions,
        );

        let responses = stack.dispatch("c N7LEM-4", &mut state).await;
        let [_, Response::Transition(Next::Call(endpoint))] = responses.as_slice() else {
            panic!("a call, got {responses:?}");
        };
        let Endpoint::Ax25 { port, dst, via, .. } = endpoint else {
            panic!("a call to one of our own addresses is AX.25, got {endpoint:?}");
        };
        assert_eq!(*port, None, "no port: packetd serves it over the loopback");
        assert_eq!(*dst, id("N7LEM-4"));
        assert!(via.is_empty());

        // A callsign we do not answer at is still a NET/ROM circuit.
        let responses = stack.dispatch("c VK2DOT", &mut state).await;
        let [_, Response::Transition(Next::Call(endpoint))] = responses.as_slice() else {
            panic!("a call, got {responses:?}");
        };
        assert!(
            matches!(endpoint, Endpoint::Netrom { .. }),
            "someone else is the router's business, got {endpoint:?}"
        );
    }

    #[tokio::test]
    async fn an_ax25_call_is_placed_from_the_callsign_of_whoever_places_it() {
        use urf::sessions::SessionRecord;
        let id = |s: &str| station::Id::parse(s).unwrap();
        let mut config = urf::test_util::test_config();
        config.services.get_or_insert_with(Default::default).node =
            Some(urf::config::services::NodeService {
                address: vec![urf::config::services::Address::Ax25 {
                    id: id("N7LEM-5"),
                    ports: urf::config::services::Ports::Every,
                }],
            });
        let (ts, cancel) = crate::test_helpers::spawn_station_with_config(config);
        std::mem::forget(cancel);
        let handles = NodeHandles {
            clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
            packet: std::sync::Arc::new(urf::test_util::Double::offering().protocol()),
            my_id: ts.my_id,
            my_alias: ts.my_alias,
            config: std::sync::Arc::clone(&ts.config),
            monitor_log: ts.monitor_log.clone(),
            started_at: jiff::Timestamp::constant(1_699_996_339, 0),
            sessions: ts.sessions.view(),
            mheard: crate::test_helpers::make_mheard(),
            station: None,
        };
        let parser =
            DefinitionsParser::<NodeCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
        let mut stack = CommandStack::new(vec![Box::new(parser)]);

        for (origin, user, src) in [
            (Origin::Circuit(Protocol::Telnet), "KZ2X", "KZ2X"),
            (Origin::Circuit(Protocol::Ssh), "KZ2X-3", "KZ2X-3"),
            (Origin::Terminal, "KZ2X", "KZ2X"),
            (Origin::Circuit(Protocol::Ax25), "KZ2X", "KZ2X-15"),
            (Origin::Circuit(Protocol::Netrom), "KZ2X-1", "KZ2X-14"),
            (Origin::Circuit(Protocol::Inp3), "KZ2X-15", "KZ2X"),
            (Origin::Circuit(Protocol::Rose), "KZ2X-7", "KZ2X-8"),
            (Origin::Circuit(Protocol::Telnet), "N7LEM", "N7LEM-5"),
        ] {
            let record =
                SessionRecord::new(id(user), id("N7LEM"), origin, std::time::Instant::now());
            let key = ts.sessions.insert(record);
            let mut state =
                State::from_key(id(user), Proven::Nothing, id("N7LEM"), key, &ts.sessions);
            let [_, Response::Transition(Next::Call(Endpoint::Ax25 { src: placed, .. }))] =
                &say(&mut stack, &mut state, "c 1 VK2DOT").await[..]
            else {
                panic!("an AX.25 link")
            };
            assert_eq!(placed.to_string(), src, "{user} over {origin:?}");
        }
    }

    #[tokio::test]
    async fn an_ax25_link_names_the_configured_source_or_the_node() {
        let mut config = urf::test_util::test_config();
        config.services.get_or_insert_with(Default::default).node =
            Some(urf::config::services::NodeService {
                address: vec![urf::config::services::Address::Ax25 {
                    id: station::Id::parse("N7LEM-5").unwrap(),
                    ports: urf::config::services::Ports::Every,
                }],
            });
        let mut stack = stack_with(config);
        let mut state = test_state();
        let [_, Response::Transition(Next::Call(Endpoint::Ax25 { src, .. }))] =
            &say(&mut stack, &mut state, "c 1 VK2DOT").await[..]
        else {
            panic!("an AX.25 link")
        };
        assert_eq!(src, &station::Id::parse("N7LEM-5").unwrap());
        let mut stack = session_stack();
        let [_, Response::Transition(Next::Call(Endpoint::Ax25 { src, .. }))] =
            &say(&mut stack, &mut state, "c 1 VK2DOT").await[..]
        else {
            panic!("an AX.25 link")
        };
        assert_eq!(src, &station::Id::parse("N7LEM").unwrap());
    }

    #[tokio::test]
    async fn a_session_that_may_not_transmit_is_refused_a_connection_out() {
        let mut stack = session_stack();
        let mut state = State::new(
            station::Id::parse("K1ABC").unwrap(),
            Proven::ListeningOnly,
            station::Id::parse("N7LEM").unwrap(),
        );
        assert_eq!(
            say(&mut stack, &mut state, "connect VK2DOT").await,
            vec![Response::Output(
                "*** CONNECT: prove your callsign here before transmitting\n".into()
            )]
        );
    }

    #[tokio::test]
    async fn a_session_that_proved_a_callsign_connects_out() {
        let mut stack = session_stack();
        let mut state = State::new(
            station::Id::parse("K1ABC").unwrap(),
            Proven::Callsign,
            station::Id::parse("N7LEM").unwrap(),
        );
        assert_eq!(
            say(&mut stack, &mut state, "connect VK2DOT").await,
            vec![
                Response::Output("Connecting to VK2DOT...\n".into()),
                Response::Transition(Next::Call(Endpoint::Netrom {
                    dst: station::Id::parse("VK2DOT").unwrap(),
                    user: station::Id::parse("K1ABC").unwrap()
                }))
            ]
        );
    }
}
