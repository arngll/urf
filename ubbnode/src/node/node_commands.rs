// SPDX-License-Identifier: ISC

//! The node's own commands, which bind `definitions/node.kdl` to
//! NodeCommands: leaving (BYE, QUIT), the session's settings (LISTEN,
//! PACLEN, IDLETIME), what the node knows about itself (VERSION, DATE,
//! USERS, INFO, STATS, DUMP, LINKED), and CONNECT.
//!
//! Design: [command-definitions](/docs/ubbnode/design/command-definitions.md)

use crate::definitions::Binding;
use crate::definitions::parsed_once;
use std::num::NonZeroU16;

use super::connect;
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
use crate::session::IdleTime;
use crate::session::PortSet;
use crate::session::State;
use async_trait::async_trait;
use bstr::ByteSlice as _;
use urf::port;
use urf::station;
use urf::transport::target::Target;
use urf_mail::octets;
use userd_client::sessions::Sessions;

/// The definitions of the node's own commands.
pub(crate) const DEFINITIONS: &str = include_str!("definitions/node.kdl");

parsed_once! {
    /// The definitions, parsed once per process.
    pub(crate) fn definitions() -> Binding<NodeCommands> = DEFINITIONS;
}

/// What the node's own commands run against.
pub(crate) struct NodeHandles {
    pub clock: urf::time::Clock,
    pub packet: std::sync::Arc<urf::packetd::Protocol>,
    pub my_id: station::Id,
    pub my_alias: Option<urf::netrom::Alias>,
    pub config: std::sync::Arc<urf_config::Config>,
    pub sessions: Sessions,
    pub mheard: urf::stationd::heard::List,
    pub station_started: Option<jiff::Timestamp>,
}

/// The node's own operations, one variant for each that its definitions
/// bind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NodeCommands {
    Bye,
    /// LISTEN: show the ports, or set them.  OFF sets no ports.
    Listen {
        ports: Option<PortSet>,
    },
    Paclen {
        length: Option<NonZeroU16>,
    },
    IdleTime {
        time: Option<IdleTime>,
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
        params: &[Reads::optional("seconds|NONE", ValueType::Word)],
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

fn shown<T: ResponseFormat>(data: &T) -> Evaluated {
    Evaluated::text(data.format())
}

/// The ports given to LISTEN, if any.  OFF gives an empty set.
fn listen_ports(bound: &Invocation<'_>) -> Result<Option<PortSet>, Diagnostic> {
    let words = bound.params_from("port")?;
    if words.is_empty() {
        return Ok(None);
    }
    let mut ports = PortSet::default();
    for word in words.iter().map(Value::to_bstring) {
        for word in word.split_str(",").filter(|w| !w.is_empty()) {
            if word.eq_ignore_ascii_case(b"off") || word == b"0" {
                return Ok(Some(PortSet::default()));
            }
            ports = octets::parse::<port::Num>(word).and_then(|port| ports.with(port)).ok_or_else(
                || Diagnostic::Malformed {
                    verb: "LISTEN".to_owned(),
                    what: octets::between("", word, " is not a port (1-16) or OFF"),
                },
            )?;
        }
    }
    Ok(Some(ports))
}

fn paclen_of(bound: &Invocation<'_>) -> Result<Option<NonZeroU16>, Diagnostic> {
    bound
        .int_opt_as::<u16>("length")?
        .map(|n| {
            NonZeroU16::new(n).ok_or_else(|| Diagnostic::BadValue {
                verb: bound.verb.name.clone(),
                place: "length".to_owned(),
                expected: "1..65535".to_owned(),
                got: n.to_string().into(),
            })
        })
        .transpose()
}

fn idle_time_of(bound: &Invocation<'_>) -> Result<Option<IdleTime>, Diagnostic> {
    let Some(word) = bound.word_opt("seconds|NONE")? else {
        return Ok(None);
    };
    if word.eq_ignore_ascii_case(b"none") {
        return Ok(Some(IdleTime::Never));
    }
    match octets::parse::<u16>(&word) {
        Some(0) => Ok(Some(IdleTime::Station)),
        Some(n) => Ok(Some(IdleTime::After(std::time::Duration::from_secs(n.into())))),
        None => Err(Diagnostic::Malformed {
            verb: bound.verb.name.clone(),
            what: octets::between("", word, " is not a number of seconds (0-65535) or NONE"),
        }),
    }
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
            Self::Paclen { length: None } => Ok(Evaluated::text(state.paclen_status())),
            Self::Paclen { length: Some(n) } => Ok(Evaluated::text(state.apply_paclen(n))),
            Self::IdleTime { time: None } => Ok(Evaluated::text(state.idletime_status())),
            Self::IdleTime { time: Some(IdleTime::Never) } if !state.proven.sysop() => {
                Err(Diagnostic::Malformed {
                    verb: "IDLETIME".to_owned(),
                    what: "only the sysop may turn the idle timeout off".into(),
                })
            }
            Self::IdleTime { time: Some(time) } => Ok(Evaluated::text(state.apply_idletime(time))),
            Self::Connect(target) => {
                Ok(connect::call(target, "CONNECT", &handles.packet, &handles.config).await)
            }
            Self::Version => Ok(Evaluated::text(commands::cmd_version())),
            Self::Date => {
                Ok(Evaluated::text(format!("{}\n", commands::cmd_date(handles.clock.now()))))
            }
            Self::Users => match handles.sessions.list().await {
                Ok(listed) => Ok(shown(&commands::users(&listed, handles.clock.now()))),
                Err(e) => Ok(Evaluated::text(format!("*** USERS: {e}\n"))),
            },
            Self::Info => match handles.sessions.list().await {
                Ok(listed) => Ok(shown(&commands::cmd_info(
                    &handles.my_id,
                    handles.my_alias.as_ref(),
                    &handles.config.station.info,
                    &listed,
                ))),
                Err(e) => Ok(Evaluated::text(format!("*** INFO: {e}\n"))),
            },
            Self::Stats => {
                let listed = match handles.sessions.list().await {
                    Ok(listed) => listed,
                    Err(e) => return Ok(Evaluated::text(format!("*** STATS: {e}\n"))),
                };
                let packetd =
                    urf::packetd::Attachment::from(handles.packet.status().await.as_ref());
                Ok(shown(&commands::cmd_stats(
                    handles.station_started,
                    state.started_at,
                    &listed,
                    packetd,
                    handles.clock.now(),
                )))
            }
            Self::Dump => match handles.sessions.list().await {
                Ok(listed) => Ok(shown(&commands::cmd_dump(
                    &handles.my_id,
                    handles.my_alias.as_ref(),
                    &listed,
                    commands::cmd_mheard_ext(&handles.mheard, None).await.as_deref(),
                    urf::packetd::Attachment::from(handles.packet.status().await.as_ref()),
                ))),
                Err(e) => Ok(Evaluated::text(format!("*** DUMP: {e}\n"))),
            },
            Self::Linked => match handles.sessions.list().await {
                Ok(listed) => Ok(shown(&commands::cmd_linked(&listed))),
                Err(e) => Ok(Evaluated::text(format!("*** LINKED: {e}\n"))),
            },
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
            "idletime" => Self::IdleTime { time: idle_time_of(bound)? },
            "connect" => {
                Self::Connect(connect::connect(bound.text_opt("target")?.unwrap_or_default())?)
            }
            "version" => Self::Version,
            "date" => Self::Date,
            "users" => Self::Users,
            "info" => Self::Info,
            "stats" => Self::Stats,
            "dump" => Self::Dump,
            "linked" => Self::Linked,
            other => return Err(Diagnostic::unknown(other)),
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
    use crate::session::mode::Next;
    use crate::test_util::{
        FIVE_MINUTES, config_with_every_network, flexnet_destinations, opening, test_state,
    };
    use urf::circuit::IdleLimit;
    use urf::port;
    use urf::stationd::heard::List;
    use urf::stationd::testing::heard::{entry, list_of};
    use urf::transport::Called;
    use urf::transport::target::Port;
    use userd_client::auth::{Role, Roles};
    use userd_client::sessions::Lines;

    const STATION_STARTED: jiff::Timestamp = jiff::Timestamp::constant(1_699_726_400, 0);

    fn handles_with(config: urf_config::Config) -> NodeHandles {
        let (ts, cancel) = crate::test_util::spawn_station_with_config(config);
        std::mem::forget(cancel);
        NodeHandles {
            clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
            packet: std::sync::Arc::new(urf::packetd::testing::Double::offering().protocol()),
            my_id: ts.my_id,
            my_alias: ts.my_alias,
            config: std::sync::Arc::clone(&ts.config),
            sessions: ts.sessions.clone(),
            mheard: crate::test_util::spawn_station().0.mheard.clone(),
            station_started: Some(STATION_STARTED),
        }
    }

    fn stack_with(config: urf_config::Config) -> CommandStack {
        let parser = DefinitionsParser::<NodeCommands>::new(
            Binding::compiled_in(DEFINITIONS),
            handles_with(config),
        );
        CommandStack::new(vec![Box::new(parser)])
    }

    fn session_stack() -> CommandStack {
        stack_with(urf_config::testing::config())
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
        assert!(defs.abbrev("nc").is_none(), "NC is the NET/ROM command");
        assert_eq!(defs.command("c").unwrap().usage(), "C[ONNECT] [target]");
        assert_eq!(defs.command("lis").unwrap().usage(), "LIS[TEN] [port...]");
        assert!(defs.command("l").is_none(), "L is no session command");
        assert_eq!(defs.command("idle").unwrap().usage(), "IDLE[TIME] [seconds|NONE]");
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
            bound("listen 17").unwrap_err().to_bstring(),
            "*** LISTEN: 17 is not a port (1-16) or OFF"
        );
        assert_eq!(
            bound("pac 128").unwrap(),
            NodeCommands::Paclen { length: NonZeroU16::new(128) }
        );
        assert_eq!(bound("idle").unwrap(), NodeCommands::IdleTime { time: None });
        assert_eq!(
            bound("idle 0").unwrap(),
            NodeCommands::IdleTime { time: Some(IdleTime::Station) }
        );
        assert_eq!(
            bound("idle 60").unwrap(),
            NodeCommands::IdleTime {
                time: Some(IdleTime::After(std::time::Duration::from_secs(60)))
            }
        );
        for none in ["idle none", "IDLETIME NONE", "Idle None"] {
            assert_eq!(
                bound(none).unwrap(),
                NodeCommands::IdleTime { time: Some(IdleTime::Never) },
                "{none}"
            );
        }
        for (line, refused) in [
            ("idle soon", "*** IDLETIME: soon is not a number of seconds (0-65535) or NONE"),
            ("idle 65536", "*** IDLETIME: 65536 is not a number of seconds (0-65535) or NONE"),
            ("idle -1", "*** IDLETIME: -1 is not a number of seconds (0-65535) or NONE"),
        ] {
            assert_eq!(bound(line).unwrap_err().to_bstring(), refused);
        }
        assert_eq!(
            bound("c 1 vk2dot").unwrap(),
            NodeCommands::Connect(Target::Ax25 {
                port: port::Num::new(1).map(Port::Number),
                dst: "VK2DOT".parse::<station::Id>().unwrap(),
                via: vec![]
            })
        );
        assert_eq!(
            bound("c").unwrap_err().to_bstring(),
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
    async fn stats_and_dump_say_what_packetd_is_serving() {
        use urf::transport::Status;
        let mut handles = handles_with(urf_config::testing::config());
        handles.packet = std::sync::Arc::new(
            urf::packetd::testing::Double {
                status: Some(Status { listeners: 1, ..Status::default() }),
                ..urf::packetd::testing::Double::offering()
            }
            .protocol(),
        );
        let parser =
            DefinitionsParser::<NodeCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
        let mut stack = CommandStack::new(vec![Box::new(parser)]);
        let mut state = test_state();
        state.started_at = jiff::Timestamp::constant(1_699_996_339, 0);

        assert_eq!(
            say(&mut stack, &mut state, "stats").await,
            vec![Response::Output(
                "Uptime: 3d 4h\nSession age: 1h 1m 1s\nSessions: 0\npacketd: attached: 1 listener(s), 0 circuit(s)\n"
                    .into()
            )]
        );
        assert_eq!(
            say(&mut stack, &mut state, "dump").await,
            vec![Response::Output(
                "=== Node State Dump ===\nCall: N7LEM\nSessions: 0\nMHeard: 0\npacketd: attached: 1 listener(s), 0 circuit(s)\n\n--- Active Sessions ---\n".into()
            )]
        );
    }

    async fn stats_of_a_station_started(station_started: Option<jiff::Timestamp>) -> Vec<Response> {
        let mut handles = handles_with(urf_config::testing::config());
        handles.packet = std::sync::Arc::new(urf::packetd::Protocol::none());
        handles.station_started = station_started;
        let parser =
            DefinitionsParser::<NodeCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
        let mut stack = CommandStack::new(vec![Box::new(parser)]);
        let mut state = test_state();
        state.started_at = jiff::Timestamp::constant(1_699_996_339, 0);
        say(&mut stack, &mut state, "stats").await
    }

    #[tokio::test]
    async fn stats_say_that_the_uptime_is_unknown_when_stationd_did_not_give_it() {
        assert_eq!(
            stats_of_a_station_started(None).await,
            vec![Response::Output(
                "Uptime: unknown\nSession age: 1h 1m 1s\nSessions: 0\npacketd: not attached\n"
                    .into()
            )]
        );
    }

    #[tokio::test]
    async fn the_uptime_is_nothing_when_the_clock_is_behind_the_time_the_station_started() {
        let later = jiff::Timestamp::constant(1_700_000_001, 0);
        assert_eq!(
            stats_of_a_station_started(Some(later)).await,
            vec![Response::Output(
                "Uptime: 0s\nSession age: 1h 1m 1s\nSessions: 0\npacketd: not attached\n".into()
            )]
        );
    }

    #[tokio::test]
    async fn dump_counts_the_stations_heard_or_says_that_the_list_is_not_available() {
        let nowhere = urf::dial::Address::Unix("/nonexistent/stationd.sock".into());
        for (mheard, expected) in [
            (list_of(vec![entry("W1AW", "vhf0"), entry("KZ2X-7", "udp0")]), "2"),
            (List::at(&nowhere), "not available"),
        ] {
            let mut handles = handles_with(urf_config::testing::config());
            handles.packet = std::sync::Arc::new(urf::packetd::Protocol::none());
            handles.mheard = mheard;
            let parser =
                DefinitionsParser::<NodeCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
            let mut stack = CommandStack::new(vec![Box::new(parser)]);
            assert_eq!(
                say(&mut stack, &mut test_state(), "dump").await,
                vec![Response::Output(
                    format!(
                        "=== Node State Dump ===\nCall: N7LEM\nSessions: 0\n\
                     MHeard: {expected}\npacketd: not attached\n\n--- Active Sessions ---\n"
                    )
                    .into()
                )]
            );
        }
    }

    #[tokio::test]
    async fn users_and_linked_show_the_sessions_userd_has_and_what_each_says_it_is_doing() {
        let sessions = userd::test_util::sessions();
        let kz2x = sessions.open(&opening("KZ2X", None)).await.unwrap();
        let w1aw = sessions.open(&opening("W1AW", None)).await.unwrap();
        let placed = userd_client::sessions::Placed {
            protocol: urf::transport::Protocol::Ax25,
            called: urf::transport::Address::Station(urf::station::testing::id("VK2DOT")),
            port: None,
        };
        w1aw.seat.call_placed(&placed).await.unwrap();
        let mut handles = handles_with(urf_config::testing::config());
        handles.sessions = sessions;
        let parser =
            DefinitionsParser::<NodeCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
        let mut stack = CommandStack::new(vec![Box::new(parser)]);
        kz2x.seat.doing("BBS", Lines::Shown).await.unwrap();
        let mut state = test_state();

        assert_eq!(
            say(&mut stack, &mut state, "users").await,
            vec![Response::Output(
                "Sessions: 2\n\
                 \x20 KZ2X (Telnet)                      BBS      00:00:00\n\
                 \x20 W1AW (Telnet)                      <--> VK2DOT (AX.25)                    00:00:00\n"
                    .into()
            )]
        );
        assert_eq!(
            say(&mut stack, &mut state, "linked").await,
            vec![Response::Output("Linked Sessions:\n  W1AW -> VK2DOT\n".into())]
        );
    }

    #[tokio::test]
    async fn info_stats_and_dump_say_that_userd_did_not_give_the_sessions() {
        let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
        let mut handles = handles_with(urf_config::testing::config());
        handles.sessions = userd_client::sessions::Sessions::at(&nowhere);
        let parser =
            DefinitionsParser::<NodeCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
        let mut stack = CommandStack::new(vec![Box::new(parser)]);
        let mut state = test_state();

        assert_eq!(
            say(&mut stack, &mut state, "info").await,
            vec![Response::Output(
                "*** INFO: userd: No such file or directory (os error 2)\n".into()
            )]
        );
        assert_eq!(
            say(&mut stack, &mut state, "stats").await,
            vec![Response::Output(
                "*** STATS: userd: No such file or directory (os error 2)\n".into()
            )]
        );
        assert_eq!(
            say(&mut stack, &mut state, "dump").await,
            vec![Response::Output(
                "*** DUMP: userd: No such file or directory (os error 2)\n".into()
            )]
        );
    }

    #[tokio::test]
    async fn the_information_commands_are_worth_their_text() {
        let mut stack = session_stack();
        let mut state = test_state();
        state.started_at = jiff::Timestamp::constant(1_699_996_339, 0);
        assert_eq!(
            say(&mut stack, &mut state, "version").await,
            vec![Response::Output(format!("ubbnode {}\n", env!("CARGO_PKG_VERSION")).into())]
        );
        assert_eq!(
            say(&mut stack, &mut state, "date").await,
            vec![Response::Output("14 Nov 2023 22:13:20 UTC\n".into())]
        );
        assert_eq!(
            say(&mut stack, &mut state, "stats").await,
            vec![Response::Output(
                "Uptime: 3d 4h\nSession age: 1h 1m 1s\nSessions: 0\npacketd: not attached\n".into()
            )]
        );
        for line in ["users", "info", "dump", "linked"] {
            let responses = say(&mut stack, &mut state, line).await;
            assert!(
                matches!(&responses[..], [Response::Output(text)] if text.ends_with(b"\n") && !text.ends_with(b"\n\n")),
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
            vec![Response::Output(
                "Paclen: default (largest frame of calls placed from now on)\n".into()
            )]
        );
        assert_eq!(
            say(&mut stack, &mut state, "pac 128").await,
            vec![Response::Output(
                "Paclen: 128 (largest frame of calls placed from now on)\n".into()
            )]
        );
        assert_eq!(state.paclen, NonZeroU16::new(128));
        assert_eq!(
            say(&mut stack, &mut state, "paclen x").await,
            vec![Response::Output("*** PACLEN: length takes an integer, not \"x\"\n".into())]
        );
        assert_eq!(
            say(&mut stack, &mut state, "paclen 0").await,
            vec![Response::Output("*** PACLEN: length takes 1..65535, not \"0\"\n".into())]
        );
        assert_eq!(state.paclen, NonZeroU16::new(128));
        say(&mut stack, &mut state, "paclen 1024").await;
        assert_eq!(state.paclen, NonZeroU16::new(1024));
        assert_eq!(
            say(&mut stack, &mut state, "idle 60").await,
            vec![Response::Output("Idle timeout: 60 seconds\n".into())]
        );
        assert_eq!(state.idle_limit, IdleLimit::After(std::time::Duration::from_secs(60)));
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
    async fn the_sysop_turns_the_idle_timeout_off_and_zero_goes_back_to_the_stations() {
        let mut stack = session_stack();
        let mut state = test_state();
        state.proven = Proven::Callsign(Role::Sysop.into());
        for (line, answer, limit) in [
            ("idletime none", "Idle timeout: never\n", IdleLimit::Never),
            ("idletime", "Idle timeout: never\n", IdleLimit::Never),
            ("idletime 0", "Idle timeout: default (300s)\n", FIVE_MINUTES),
            ("idletime", "Idle timeout: 300 seconds\n", FIVE_MINUTES),
        ] {
            assert_eq!(
                say(&mut stack, &mut state, line).await,
                vec![Response::Output(answer.into())]
            );
            assert_eq!(state.idle_limit, limit, "{line}");
        }
    }

    #[tokio::test]
    async fn a_caller_who_is_not_the_sysop_cannot_turn_the_idle_timeout_off() {
        let mut stack = session_stack();
        let mut state = test_state();
        for proven in [
            Proven::Nothing,
            Proven::Callsign(Roles::default()),
            Proven::Callsign(Role::TrafficHandler.into()),
        ] {
            state.proven = proven;
            assert_eq!(
                say(&mut stack, &mut state, "idletime none").await,
                vec![Response::Output(
                    "*** IDLETIME: only the sysop may turn the idle timeout off\n".into()
                )]
            );
            assert_eq!(state.idle_limit, FIVE_MINUTES);
        }
    }

    #[tokio::test]
    async fn connect_names_where_it_goes_and_leaves_for_it() {
        let mut stack = session_stack();
        let mut state = test_state();
        let vk2dot = "VK2DOT".parse::<station::Id>().unwrap();
        assert_eq!(
            say(&mut stack, &mut state, "connect VK2DOT").await,
            vec![
                Response::Output("Connecting to VK2DOT...\n".into()),
                Response::Transition(Next::Call(Called::Netrom { dst: vk2dot }))
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "C 2043651001 N0CALL").await,
            vec![
                Response::Output("Connecting to N0CALL at 2043651001...\n".into()),
                Response::Transition(Next::Call(Called::Rose {
                    dst: "2043651001".parse::<urf::rose::Address>().unwrap(),
                    called: Some("N0CALL".parse::<station::Id>().unwrap()),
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

    #[tokio::test]
    async fn connect_calls_on_the_port_it_is_given_by_name() {
        let mut stack = session_stack();
        assert_eq!(
            say(&mut stack, &mut test_state(), "c vhf0 brock").await,
            vec![
                Response::Output("Connecting to BROCK on port vhf0...\n".into()),
                Response::Transition(Next::Call(Called::Ax25 {
                    port: Some("vhf0".parse().unwrap()),
                    dst: "BROCK".parse::<station::Id>().unwrap(),
                    via: Vec::new(),
                }))
            ]
        );
        assert_eq!(
            say(&mut stack, &mut test_state(), "c nope brock").await,
            vec![Response::Output("*** CONNECT: there is no port nope\n".into())]
        );
    }

    fn station_with_flexnet(config: urf_config::Config) -> CommandStack {
        let networks = urf::packetd::Networks {
            routes: urf::station::wire::Routes {
                flexnet: flexnet_destinations(),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut handles = handles_with(config);
        handles.packet = std::sync::Arc::new(
            urf::packetd::testing::Double { networks: Some(networks), ..Default::default() }
                .protocol(),
        );
        let parser =
            DefinitionsParser::<NodeCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
        CommandStack::new(vec![Box::new(parser)])
    }

    #[tokio::test]
    async fn connect_with_a_star_calls_a_destination_of_flexnet() {
        let mut stack = station_with_flexnet(config_with_every_network());
        assert_eq!(
            say(&mut stack, &mut test_state(), "c *db0fhn-3").await,
            vec![
                Response::Output("Connecting to DB0FHN-3...\n".into()),
                Response::Transition(Next::Call(Called::Ax25 {
                    port: None,
                    dst: "DB0FHN-3".parse::<station::Id>().unwrap(),
                    via: Vec::new(),
                }))
            ]
        );
        assert_eq!(
            say(&mut stack, &mut test_state(), "c *w1aw").await,
            vec![Response::Output("*** CONNECT: FlexNet has no route to W1AW\n".into())]
        );
    }

    #[tokio::test]
    async fn connect_with_a_star_says_that_the_station_does_not_do_flexnet() {
        let mut stack = station_with_flexnet(urf_config::testing::config());
        assert_eq!(
            say(&mut stack, &mut test_state(), "c *db0fhn-3").await,
            vec![Response::Output("*** CONNECT: this station does not do FlexNet\n".into())]
        );
    }

    /// A connect to an address that this station answers goes to the
    /// loopback, because a station's own addresses are not in the routing
    /// table and a NET/ROM circuit is offered only to a NET/ROM listener.
    #[tokio::test]
    async fn a_connect_to_an_address_we_answer_at_names_no_port() {
        let id = |s: &str| s.parse::<station::Id>().unwrap();
        let mut config = urf_config::testing::config();
        // One of our services, on an SSID of its own.
        config.services.get_or_insert_with(Default::default).spawn =
            vec![urf_config::services::SpawnServiceConfig {
                attach: urf_config::services::Attach::Tty,
                name: urf_config::services::Name::parse("TTYLINK").unwrap(),
                program: urf_config::services::Program::parse("/nonexistent").unwrap(),
                args: Vec::new(),
                address: vec![urf_config::services::Address::Ax25 {
                    id: id("N7LEM-4"),
                    ports: urf::port::Ports::Every,
                }],
            }];
        let (ts, cancel) = crate::test_util::spawn_station_with_config(config);
        std::mem::forget(cancel);
        let handles = NodeHandles {
            clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
            packet: std::sync::Arc::new(urf::packetd::testing::Double::offering().protocol()),
            my_id: ts.my_id,
            my_alias: ts.my_alias,
            config: std::sync::Arc::clone(&ts.config),
            sessions: ts.sessions.clone(),
            mheard: crate::test_util::spawn_station().0.mheard.clone(),
            station_started: Some(STATION_STARTED),
        };
        let parser =
            DefinitionsParser::<NodeCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
        let mut stack = CommandStack::new(vec![Box::new(parser)]);
        let mut state = State::new(
            id("N7LEM"),
            crate::session::Proven::Callsign(Role::Sysop.into()),
            id("N7LEM"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );

        let responses = stack.dispatch("c N7LEM-4", &mut state).await;
        let [_, Response::Transition(Next::Call(called))] = responses.as_slice() else {
            panic!("a call, got {responses:?}");
        };
        assert_eq!(
            *called,
            Called::Ax25 { port: None, dst: id("N7LEM-4"), via: Vec::new() },
            "no port: packetd serves it over the loopback"
        );

        let responses = stack.dispatch("c N7LEM", &mut state).await;
        let [_, Response::Transition(Next::Call(called))] = responses.as_slice() else {
            panic!("a call, got {responses:?}");
        };
        assert_eq!(*called, Called::Ax25 { port: None, dst: id("N7LEM"), via: Vec::new() });

        // A callsign we do not answer is still a NET/ROM circuit.
        let responses = stack.dispatch("c VK2DOT", &mut state).await;
        let [_, Response::Transition(Next::Call(called))] = responses.as_slice() else {
            panic!("a call, got {responses:?}");
        };
        assert_eq!(
            *called,
            Called::Netrom { dst: id("VK2DOT") },
            "someone else is the router's business"
        );
    }

    #[tokio::test]
    async fn a_session_that_proved_a_callsign_connects_out() {
        let mut stack = session_stack();
        let mut state = State::new(
            "K1ABC".parse::<station::Id>().unwrap(),
            Proven::Callsign(Roles::default()),
            "N7LEM".parse::<station::Id>().unwrap(),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );
        assert_eq!(
            say(&mut stack, &mut state, "connect VK2DOT").await,
            vec![
                Response::Output("Connecting to VK2DOT...\n".into()),
                Response::Transition(Next::Call(Called::Netrom {
                    dst: "VK2DOT".parse::<station::Id>().unwrap(),
                }))
            ]
        );
    }
}
