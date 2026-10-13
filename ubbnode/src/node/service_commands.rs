// SPDX-License-Identifier: ISC

//! The service commands, one definitions list and one command set
//! per subsystem so each is on the stack only when its subsystem
//! is: CHAT and BBS/MAIL leave for their mode, WP looks a station
//! up, APRS asks its service, and CMS and FLMSG report their
//! subsystems absent.
//!
//! Design: [command-definitions](/docs/sessiond/design/command-definitions.md)

use crate::command;
use crate::command::definitions::Binding;
use crate::command::definitions::Diagnostic;
use crate::command::definitions::Invocation;
use crate::command::definitions::Value;
use crate::command::definitions::ValueType;
use crate::command::eval::Bound;
use crate::command::eval::Commands;
use crate::command::eval::Control;
use crate::command::eval::Evaluated;
use crate::command::eval::Reads;
use crate::command::eval::Signature;
use crate::command::format::ResponseFormat;
use crate::commands;
use crate::session::State;
use crate::session::mode::Next;
use async_trait::async_trait;
use std::sync::LazyLock;
use urf::types::station;

pub(crate) const WP: &str = include_str!("definitions/wp.kdl");
pub(crate) const CMS: &str = include_str!("definitions/cms.kdl");
pub(crate) const MAIL: &str = include_str!("definitions/mail.kdl");
pub(crate) const CHAT: &str = include_str!("definitions/chat.kdl");
pub(crate) const CONVERS: &str = include_str!("definitions/convers.kdl");
pub(crate) const APRS: &str = include_str!("definitions/aprs.kdl");
pub(crate) const APRS_SYSOP: &str = include_str!("definitions/aprs_sysop.kdl");

macro_rules! parsed_once {
    ($name:ident, $kdl:expr, $set:ty) => {
        /// The definitions, parsed once for the binary.
        pub(crate) fn $name() -> &'static Binding<$set> {
            static PARSED: LazyLock<Binding<$set>> = LazyLock::new(|| Binding::compiled_in($kdl));
            &PARSED
        }
    };
}
parsed_once!(wp_definitions, WP, WpCommands);
parsed_once!(cms_definitions, CMS, CmsCommands);
parsed_once!(mail_definitions, MAIL, MailCommands);
parsed_once!(chat_definitions, CHAT, ChatCommands);
parsed_once!(convers_definitions, CONVERS, ConversCommands);
parsed_once!(aprs_definitions, APRS, AprsCommands);
parsed_once!(aprs_sysop_definitions, APRS_SYSOP, AprsSysopCommands);

// ── WP ──────────────────────────────────────────────────────────────

const WP_SIGNATURES: &[Signature] = &[Signature {
    operation: "wp",
    params: &[Reads::optional("call", ValueType::Station)],
    quals: &[],
}];

/// What WP runs against: the store.
pub(crate) struct WpHandles {
    pub wp: crate::store::wp::Handle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WpCommands {
    Lookup { call: Option<station::Callsign> },
}

impl Bound for WpCommands {
    const NAME: &'static str = "WpCommands";

    fn signatures() -> &'static [Signature] {
        WP_SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "wp" => Ok(Self::Lookup {
                call: match bound.param("call")? {
                    Some(Value::Station(id)) => Some(*id.operator()),
                    _ => None,
                },
            }),
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

#[async_trait]
impl Commands for WpCommands {
    type Context = WpHandles;

    async fn run(
        self,
        context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        let Self::Lookup { call } = self;
        Ok(Evaluated::text(commands::cmd_wp(&context.wp, call.as_ref()).format()))
    }
}

// ── CMS and FLMSG ───────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CmsCommands {
    Cms,
    Flmsg,
}

impl Bound for CmsCommands {
    const NAME: &'static str = "CmsCommands";

    fn signatures() -> &'static [Signature] {
        &[
            Signature { operation: "cms", params: &[], quals: &[] },
            Signature { operation: "flmsg", params: &[], quals: &[] },
        ]
    }

    fn bind(operation: &str, _bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "cms" => Ok(Self::Cms),
            "flmsg" => Ok(Self::Flmsg),
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

#[async_trait]
impl Commands for CmsCommands {
    type Context = ();

    async fn run(
        self,
        _context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        Ok(Evaluated::text(match self {
            Self::Cms => "CMS status: not running\n".to_owned(),
            Self::Flmsg => "FLMSG: not configured\n".to_owned(),
        }))
    }
}

// ── BBS ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MailCommands {
    Enter,
}

impl Bound for MailCommands {
    const NAME: &'static str = "MailCommands";

    fn signatures() -> &'static [Signature] {
        &[Signature { operation: "bbs", params: &[], quals: &[] }]
    }

    fn bind(operation: &str, _bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "bbs" => Ok(Self::Enter),
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

#[async_trait]
impl Commands for MailCommands {
    type Context = ();

    async fn run(
        self,
        _context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        Ok(Evaluated::then(Control::Transition(Next::Bbs)))
    }
}

// ── CHAT ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChatCommands {
    Enter,
}

impl Bound for ChatCommands {
    const NAME: &'static str = "ChatCommands";

    fn signatures() -> &'static [Signature] {
        &[Signature { operation: "chat", params: &[], quals: &[] }]
    }

    fn bind(operation: &str, _bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "chat" => Ok(Self::Enter),
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

#[async_trait]
impl Commands for ChatCommands {
    type Context = ();

    async fn run(
        self,
        _context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        Ok(Evaluated::then(Control::Transition(Next::Chat)))
    }
}

// ── CONVERS ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConversCommands {
    Enter,
}

impl Bound for ConversCommands {
    const NAME: &'static str = "ConversCommands";

    fn signatures() -> &'static [Signature] {
        &[Signature { operation: "convers", params: &[], quals: &[] }]
    }

    fn bind(operation: &str, _bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "convers" => Ok(Self::Enter),
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

#[async_trait]
impl Commands for ConversCommands {
    type Context = ();

    async fn run(
        self,
        _context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        Ok(Evaluated::then(Control::Transition(Next::Convers)))
    }
}

// ── APRS ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AprsCommands {
    Status,
    Send { call: station::Id, text: String },
}

const APRS_SIGNATURES: &[Signature] = &[
    Signature { operation: "aprs", params: &[], quals: &[] },
    Signature {
        operation: "aprssend",
        params: &[
            Reads::required("call", ValueType::Station),
            Reads::required("text", ValueType::Text),
        ],
        quals: &[],
    },
];

impl Bound for AprsCommands {
    const NAME: &'static str = "AprsCommands";

    fn signatures() -> &'static [Signature] {
        APRS_SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "aprs" => Ok(Self::Status),
            "aprssend" => {
                Ok(Self::Send { call: bound.station("call")?, text: bound.text("text")? })
            }
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

#[async_trait]
impl Commands for AprsCommands {
    type Context = AprsHandles;

    async fn run(
        self,
        context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::Status => Ok(Evaluated::text(status(context).await.format())),
            Self::Send { call, text: message } => {
                match context.aprs.send_message(call.to_string(), message).await {
                    Ok(msg_no) => {
                        Ok(Evaluated::text(format!("APRS message {msg_no} to {call} queued\n")))
                    }
                    Err(e) => Ok(Evaluated::text(format!("*** APRSSEND: {e}\n"))),
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AprsSysopCommands {
    Status,
    KillObject { name: String },
}

const APRS_SYSOP_SIGNATURES: &[Signature] = &[Signature {
    operation: "aprs",
    params: &[
        Reads::optional("what", ValueType::Word),
        Reads::optional("action", ValueType::Word),
        Reads::optional("name", ValueType::Text),
    ],
    quals: &[],
}];

impl Bound for AprsSysopCommands {
    const NAME: &'static str = "AprsSysopCommands";

    fn signatures() -> &'static [Signature] {
        APRS_SYSOP_SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        if operation != "aprs" {
            return Err(Diagnostic::unknown(operation));
        }
        let said = |word: &Option<String>, is: &str| {
            word.as_deref().is_some_and(|w| w.eq_ignore_ascii_case(is))
        };
        match (bound.word_opt("what")?, bound.word_opt("action")?, bound.text_opt("name")?) {
            (None, None, None) => Ok(Self::Status),
            (what, action, Some(name)) if said(&what, "object") && said(&action, "kill") => {
                Ok(Self::KillObject { name })
            }
            _ => Err(Diagnostic::Usage(bound.verb.usage())),
        }
    }
}

#[async_trait]
impl Commands for AprsSysopCommands {
    type Context = AprsHandles;

    async fn run(
        self,
        context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::Status => Ok(Evaluated::text(status(context).await.format())),
            Self::KillObject { name } => {
                Ok(Evaluated::text(match context.aprs.kill_object(&name).await {
                    Ok(true) => format!("APRS object {name} killed\n"),
                    Ok(false) => format!("*** APRS: there is no object {name}\n"),
                    Err(e) => format!("*** APRS: {e}\n"),
                }))
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct AprsHandles {
    pub aprs: crate::aprs::client::Client,
    pub position: Option<urf::types::geo::Position>,
}

/// What the APRS service knows, as the command shows it.
async fn status(handles: &AprsHandles) -> command::AprsData {
    let AprsHandles { aprs, position } = handles;
    let (Ok(stations), Ok(messages_pending)) =
        (aprs.stations().await, aprs.messages_pending().await)
    else {
        return command::AprsData { station_count: 0, messages_pending: 0, stations: vec![] };
    };
    let station_count = stations.len();
    let stations = stations
        .into_iter()
        .take(20)
        .filter_map(|st| {
            let id = station::Id::parse(&st.id).ok()?;
            Some(command::AprsStation {
                id,
                pos: st.pos.map(|p| (p.lat, p.lon)),
                range: position
                    .zip(st.pos)
                    .map(|(here, there)| crate::aprs::geo::range(&here, &there)),
                packet_count: st.packet_count,
                last_port: st.last_port.into(),
            })
        })
        .collect();
    command::AprsData { station_count, messages_pending, stations }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::definitions::Definitions;
    use crate::command::definitions_parser::DefinitionsParser;
    use crate::command::stack::CommandStack;
    use crate::node::text_ui::Response;
    use crate::session::Proven;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id, Proven::Nothing, id)
    }

    #[test]
    fn aprssend_binds_the_call_and_the_text() {
        let bound = aprs_definitions().resolve("aprssend W1AW hello there").unwrap();
        assert_eq!(
            AprsCommands::bind(&bound.verb.bind, &bound).unwrap(),
            AprsCommands::Send {
                call: station::Id::parse("W1AW").unwrap(),
                text: "hello there".into()
            }
        );
        let bound = aprs_definitions().resolve("aprss w1aw-7 hi").unwrap();
        assert_eq!(
            AprsCommands::bind(&bound.verb.bind, &bound).unwrap(),
            AprsCommands::Send { call: station::Id::parse("W1AW-7").unwrap(), text: "hi".into() }
        );
    }

    #[test]
    fn a_sysops_aprs_is_the_status_or_kills_an_object() {
        let bind = |line: &str| {
            let bound = aprs_sysop_definitions().resolve(line).unwrap();
            AprsSysopCommands::bind(&bound.verb.bind, &bound)
        };
        let usage =
            || Err(Diagnostic::Usage(aprs_sysop_definitions().command("aprs").unwrap().usage()));
        assert_eq!(bind("aprs"), Ok(AprsSysopCommands::Status));
        assert_eq!(bind("ap"), Ok(AprsSysopCommands::Status));
        assert_eq!(
            bind("aprs object kill LEMFEST"),
            Ok(AprsSysopCommands::KillObject { name: "LEMFEST".into() })
        );
        assert_eq!(
            bind("APRS OBJECT KILL W1AW net"),
            Ok(AprsSysopCommands::KillObject { name: "W1AW net".into() })
        );
        assert_eq!(bind("aprs object"), usage());
        assert_eq!(bind("aprs object kill"), usage());
    }

    #[test]
    fn each_list_is_held_to_its_command_set() {
        let defs = |kdl: &str| Definitions::parse(kdl).unwrap();
        assert_eq!(defs(WP).aligned_with(WpCommands::signatures()), Ok(()));
        assert_eq!(defs(CMS).aligned_with(CmsCommands::signatures()), Ok(()));
        assert_eq!(defs(MAIL).aligned_with(MailCommands::signatures()), Ok(()));
        assert_eq!(defs(CHAT).aligned_with(ChatCommands::signatures()), Ok(()));
        assert_eq!(defs(CONVERS).aligned_with(ConversCommands::signatures()), Ok(()));
        assert_eq!(defs(APRS).aligned_with(AprsCommands::signatures()), Ok(()));
        assert_eq!(defs(APRS_SYSOP).aligned_with(AprsSysopCommands::signatures()), Ok(()));
        assert_eq!(defs(MAIL).binds(), Some("MailCommands"));
        let mail = defs(MAIL);
        assert_eq!(mail.command("bb").unwrap().bind, "bbs");
        assert!(mail.command("ma").is_none());
        assert!(mail.command("m").is_none());
        assert_eq!(defs(WP).command("wp").unwrap().usage(), "WP [call]");
    }

    #[test]
    fn definitions_that_bind_another_set_are_refused() {
        use crate::command::definitions::BindingError;
        let misbound = Definitions::parse(MAIL).unwrap().bound::<ChatCommands>().err();
        assert_eq!(
            misbound,
            Some(BindingError::Misbound { bound: "MailCommands".into(), expected: "ChatCommands" })
        );
        assert_eq!(
            misbound.map(|e| e.to_string()).as_deref(),
            Some("the definitions bind MailCommands, not ChatCommands")
        );
        let unbound = Definitions::parse(
            "command \"n*ew\" category=\"Mail\" help=\"New\" returns=\"msglist\"",
        )
        .unwrap()
        .bound::<ChatCommands>()
        .err();
        assert_eq!(unbound, Some(BindingError::Unbound { expected: "ChatCommands" }));
        assert_eq!(
            unbound.map(|e| e.to_string()).as_deref(),
            Some("the definitions bind no set; ChatCommands was expected")
        );
    }

    #[tokio::test]
    async fn the_bbs_has_one_name() {
        let parser = DefinitionsParser::<MailCommands>::new(Binding::compiled_in(MAIL), ());
        let mut stack = CommandStack::new(vec![Box::new(parser)]);
        let mut state = test_state();
        assert_eq!(
            stack.dispatch("mail", &mut state).await,
            vec![Response::Output("*** Unknown command: mail\n".into())]
        );
    }

    #[tokio::test]
    async fn the_mode_commands_leave_for_their_mode() {
        let mut stack = CommandStack::new(vec![
            Box::new(DefinitionsParser::<MailCommands>::new(Binding::compiled_in(MAIL), ())),
            Box::new(DefinitionsParser::<ChatCommands>::new(Binding::compiled_in(CHAT), ())),
            Box::new(DefinitionsParser::<ConversCommands>::new(Binding::compiled_in(CONVERS), ())),
        ]);
        let mut state = test_state();
        assert_eq!(stack.dispatch("bbs", &mut state).await, vec![Response::Transition(Next::Bbs)]);
        assert_eq!(
            stack.dispatch("chat", &mut state).await,
            vec![Response::Transition(Next::Chat)]
        );
        assert_eq!(
            stack.dispatch("convers", &mut state).await,
            vec![Response::Transition(Next::Convers)]
        );
        assert_eq!(
            stack.dispatch("conv", &mut state).await,
            vec![Response::Transition(Next::Convers)],
            "the shortest the conference answers to"
        );
    }

    #[tokio::test]
    async fn the_status_commands_are_worth_their_text() {
        let (shared, cancel) = crate::test_helpers::spawn_station();
        std::mem::forget(cancel);
        let handles = WpHandles { wp: shared.wp.clone() };
        let mut stack = CommandStack::new(vec![
            Box::new(DefinitionsParser::<CmsCommands>::new(Binding::compiled_in(CMS), ())),
            Box::new(DefinitionsParser::<WpCommands>::new(Binding::compiled_in(WP), handles)),
        ]);
        let mut state = test_state();
        assert_eq!(
            stack.dispatch("cms", &mut state).await,
            vec![Response::Output("CMS status: not running\n".into())]
        );
        assert_eq!(
            stack.dispatch("flmsg", &mut state).await,
            vec![Response::Output("FLMSG: not configured\n".into())]
        );
        let summary = crate::commands::cmd_wp(&shared.wp, None).format();
        assert_eq!(stack.dispatch("wp", &mut state).await, vec![Response::Output(summary)]);
        let looked_up =
            crate::commands::cmd_wp(&shared.wp, Some(&station::Callsign::of("K1ABC").unwrap()))
                .format();
        assert_eq!(stack.dispatch("wp k1abc", &mut state).await, vec![Response::Output(looked_up)]);
    }
}
