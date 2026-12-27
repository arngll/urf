// SPDX-License-Identifier: ISC

//! The commands for the station's services.  Each service has its own
//! definitions and command set, so that they can be left off the stack when
//! the service is not configured.  CHAT, CONVERS and BBS/MAIL switch to
//! their mode, WP looks up a station, APRS queries the APRS service, and
//! CMS and FLMSG report that they are not available.
//!
//! Design: [command-definitions](/docs/ubbnode/design/command-definitions.md)

use crate::command;
use crate::command::eval::Commands;
use crate::command::eval::Control;
use crate::command::eval::Evaluated;
use crate::command::format::ResponseFormat;
use crate::commands;
use crate::definitions::Binding;
use crate::definitions::Diagnostic;
use crate::definitions::Invocation;
use crate::definitions::Value;
use crate::definitions::ValueType;
use crate::definitions::bind::Bound;
use crate::definitions::bind::Reads;
use crate::definitions::bind::Signature;
use crate::definitions::parsed_once;
use crate::session::State;
use crate::session::mode::Next;
use async_trait::async_trait;
use bstr::BString;
use urf::station;
use urf_mail::octets;

pub(crate) const WP: &str = include_str!("definitions/wp.kdl");
pub(crate) const CMS: &str = include_str!("definitions/cms.kdl");
pub(crate) const MAIL: &str = include_str!("definitions/mail.kdl");
pub(crate) const CHAT: &str = include_str!("definitions/chat.kdl");
pub(crate) const CONVERS: &str = include_str!("definitions/convers.kdl");
pub(crate) const APRS: &str = include_str!("definitions/aprs.kdl");
pub(crate) const APRS_SYSOP: &str = include_str!("definitions/aprs_sysop.kdl");

parsed_once! { pub(crate) fn wp_definitions() -> Binding<WpCommands> = WP; }
parsed_once! { pub(crate) fn cms_definitions() -> Binding<CmsCommands> = CMS; }
parsed_once! { pub(crate) fn mail_definitions() -> Binding<Enter> = MAIL; }
parsed_once! { pub(crate) fn chat_definitions() -> Binding<Enter> = CHAT; }
parsed_once! { pub(crate) fn convers_definitions() -> Binding<Enter> = CONVERS; }
parsed_once! { pub(crate) fn aprs_definitions() -> Binding<AprsCommands> = APRS; }
parsed_once! { pub(crate) fn aprs_sysop_definitions() -> Binding<AprsSysopCommands> = APRS_SYSOP; }

// ── WP ──────────────────────────────────────────────────────────────

const WP_SIGNATURES: &[Signature] = &[Signature {
    operation: "wp",
    params: &[Reads::optional("call", ValueType::Station)],
    quals: &[],
}];

/// What WP runs against: the store.
pub(crate) struct WpHandles {
    pub wp: userd_client::wp::Handle,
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
        Ok(Evaluated::text(match commands::cmd_wp(&context.wp, call.as_ref()).await {
            Ok(found) => found.format(),
            Err(e) => format!("*** WP: {e}\n").into(),
        }))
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
            Self::Cms => "CMS status: not running\n",
            Self::Flmsg => "FLMSG: not configured\n",
        }))
    }
}

// ── BBS, CHAT, CONVERS ──────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Enter;

impl Bound for Enter {
    const NAME: &'static str = "Enter";

    fn signatures() -> &'static [Signature] {
        &[Signature { operation: "enter", params: &[], quals: &[] }]
    }

    fn bind(operation: &str, _bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "enter" => Ok(Self),
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

#[async_trait]
impl Commands for Enter {
    type Context = Next;

    async fn run(
        self,
        context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        Ok(Evaluated::then(Control::Transition(context.clone())))
    }
}

// ── APRS ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AprsCommands {
    Status,
    Send { call: station::Id, text: BString },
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
            Self::Status => Ok(Evaluated::text(status(context).await)),
            Self::Send { call, text: message } => {
                match context.aprs.send_message(call.to_string(), &message).await {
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
    KillObject { name: BString },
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
        let said = |word: &Option<BString>, is: &str| {
            word.as_ref().is_some_and(|word| word.eq_ignore_ascii_case(is.as_bytes()))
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
            Self::Status => Ok(Evaluated::text(status(context).await)),
            Self::KillObject { name } => {
                Ok(Evaluated::text(match context.aprs.kill_object(&name).await {
                    Ok(true) => octets::between("APRS object ", name, " killed\n"),
                    Ok(false) => octets::between("*** APRS: there is no object ", name, "\n"),
                    Err(e) => format!("*** APRS: {e}\n").into(),
                }))
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct AprsHandles {
    pub aprs: aprsd_client::Client,
    pub position: Option<urf::geo::Position>,
}

/// The APRS service's status, for the APRS command to show.
async fn status(handles: &AprsHandles) -> BString {
    match tracked(handles).await {
        Ok(data) => data.format(),
        Err(e) => format!("*** APRS: {e}\n").into(),
    }
}

async fn tracked(handles: &AprsHandles) -> Result<command::AprsData, aprsd_client::Error> {
    let AprsHandles { aprs, position } = handles;
    let stations = aprs.stations().await?;
    let messages_pending = aprs.messages_pending().await?;
    let station_count = stations.len();
    let stations = stations
        .into_iter()
        .take(20)
        .filter_map(|st| {
            let id = st.id.parse::<station::Id>().ok()?;
            Some(command::AprsStation {
                id,
                pos: st.pos.map(|p| (p.lat, p.lon)),
                range: position
                    .zip(st.pos)
                    .map(|(here, there)| aprsd_client::geo::range(&here, &there)),
                packet_count: st.packet_count,
                last_port: st.last_port.clone(),
            })
        })
        .collect();
    Ok(command::AprsData { station_count, messages_pending, stations })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::definitions_parser::DefinitionsParser;
    use crate::command::stack::CommandStack;
    use crate::definitions::Definitions;
    use crate::node::text_ui::Response;
    use crate::test_util::test_state;

    #[test]
    fn aprssend_binds_the_call_and_the_text() {
        let bound = aprs_definitions().resolve("aprssend W1AW hello there").unwrap();
        assert_eq!(
            AprsCommands::bind(&bound.verb.bind, &bound).unwrap(),
            AprsCommands::Send {
                call: "W1AW".parse::<station::Id>().unwrap(),
                text: "hello there".into()
            }
        );
        let bound = aprs_definitions().resolve("aprss w1aw-7 hi").unwrap();
        assert_eq!(
            AprsCommands::bind(&bound.verb.bind, &bound).unwrap(),
            AprsCommands::Send {
                call: "W1AW-7".parse::<station::Id>().unwrap(),
                text: "hi".into()
            }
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
        assert_eq!(defs(MAIL).aligned_with(Enter::signatures()), Ok(()));
        assert_eq!(defs(CHAT).aligned_with(Enter::signatures()), Ok(()));
        assert_eq!(defs(CONVERS).aligned_with(Enter::signatures()), Ok(()));
        assert_eq!(defs(APRS).aligned_with(AprsCommands::signatures()), Ok(()));
        assert_eq!(defs(APRS_SYSOP).aligned_with(AprsSysopCommands::signatures()), Ok(()));
        assert_eq!(defs(MAIL).binds(), Some("Enter"));
        assert_eq!(defs(CHAT).binds(), Some("Enter"));
        assert_eq!(defs(CONVERS).binds(), Some("Enter"));
        let mail = defs(MAIL);
        assert_eq!(mail.command("bb").unwrap().bind, "enter");
        assert!(mail.command("ma").is_none());
        assert!(mail.command("m").is_none());
        assert_eq!(defs(WP).command("wp").unwrap().usage(), "WP [call]");
    }

    #[test]
    fn definitions_that_bind_another_set_are_refused() {
        use crate::definitions::BindingError;
        let misbound = Definitions::parse(MAIL).unwrap().bound::<CmsCommands>().err();
        assert_eq!(
            misbound,
            Some(BindingError::Misbound { bound: "Enter".into(), expected: "CmsCommands" })
        );
        assert_eq!(
            misbound.map(|e| e.to_string()).as_deref(),
            Some("the definitions bind Enter, not CmsCommands")
        );
        let unbound = Definitions::parse(
            "command \"n*ew\" category=\"Mail\" help=\"New\" returns=\"msglist\"",
        )
        .unwrap()
        .bound::<Enter>()
        .err();
        assert_eq!(unbound, Some(BindingError::Unbound { expected: "Enter" }));
        assert_eq!(
            unbound.map(|e| e.to_string()).as_deref(),
            Some("the definitions bind no set; Enter was expected")
        );
    }

    #[tokio::test]
    async fn the_bbs_has_one_name() {
        let parser = DefinitionsParser::<Enter>::new(Binding::compiled_in(MAIL), Next::Bbs);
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
            Box::new(DefinitionsParser::<Enter>::new(Binding::compiled_in(MAIL), Next::Bbs)),
            Box::new(DefinitionsParser::<Enter>::new(Binding::compiled_in(CHAT), Next::Chat)),
            Box::new(DefinitionsParser::<Enter>::new(Binding::compiled_in(CONVERS), Next::Convers)),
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
    async fn aprs_says_that_aprsd_cannot_be_reached_to_a_caller_and_to_a_sysop() {
        let dir = tempfile::tempdir().unwrap();
        let nowhere = urf::dial::Address::Unix(dir.path().join("aprsd"));
        let handles = AprsHandles { aprs: aprsd_client::Client::connect(&nowhere), position: None };
        let mut state = test_state();
        let gone = vec![Response::Output("*** APRS: the APRS daemon is gone\n".into())];
        let aprs = Binding::compiled_in(APRS);
        let mut caller = CommandStack::new(vec![Box::new(DefinitionsParser::<AprsCommands>::new(
            aprs,
            handles.clone(),
        ))]);
        assert_eq!(caller.dispatch("aprs", &mut state).await, gone);
        let aprs = Binding::compiled_in(APRS_SYSOP);
        let mut sysop = CommandStack::new(vec![Box::new(
            DefinitionsParser::<AprsSysopCommands>::new(aprs, handles),
        )]);
        assert_eq!(sysop.dispatch("aprs", &mut state).await, gone);
    }

    struct ReceiveOnly;

    #[tonic::async_trait]
    impl aprs_api::aprs_server::Aprs for ReceiveOnly {
        async fn stations(
            &self,
            _: tonic::Request<aprs_api::StationsRequest>,
        ) -> Result<tonic::Response<aprs_api::StationsReply>, tonic::Status> {
            Ok(tonic::Response::new(aprs_api::StationsReply::default()))
        }

        async fn station(
            &self,
            _: tonic::Request<aprs_api::StationRequest>,
        ) -> Result<tonic::Response<aprs_api::StationReply>, tonic::Status> {
            Ok(tonic::Response::new(aprs_api::StationReply::default()))
        }

        async fn messages_pending(
            &self,
            _: tonic::Request<aprs_api::MessagesPendingRequest>,
        ) -> Result<tonic::Response<aprs_api::MessagesPendingReply>, tonic::Status> {
            Ok(tonic::Response::new(aprs_api::MessagesPendingReply::default()))
        }

        async fn send_message(
            &self,
            _: tonic::Request<aprs_api::SendMessageRequest>,
        ) -> Result<tonic::Response<aprs_api::SendMessageReply>, tonic::Status> {
            Err(tonic::Status::failed_precondition("aprsd is configured to receive only"))
        }

        async fn kill_object(
            &self,
            _: tonic::Request<aprs_api::KillObjectRequest>,
        ) -> Result<tonic::Response<aprs_api::KillObjectReply>, tonic::Status> {
            Ok(tonic::Response::new(aprs_api::KillObjectReply::default()))
        }
    }

    async fn aprssend(aprs: &urf::dial::Address) -> Vec<Response> {
        let handles = AprsHandles { aprs: aprsd_client::Client::connect(aprs), position: None };
        let mut stack = CommandStack::new(vec![Box::new(DefinitionsParser::<AprsCommands>::new(
            Binding::compiled_in(APRS),
            handles,
        ))]);
        stack.dispatch("aprssend W1AW hello", &mut test_state()).await
    }

    #[tokio::test]
    async fn aprssend_says_whether_aprsd_is_gone_or_only_receives() {
        let dir = tempfile::tempdir().unwrap();
        let nowhere = urf::dial::Address::Unix(dir.path().join("aprsd"));
        assert_eq!(
            aprssend(&nowhere).await,
            vec![Response::Output("*** APRSSEND: the APRS daemon is gone\n".into())]
        );
        let socket = dir.path().join("aprs.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(aprs_api::aprs_server::AprsServer::new(ReceiveOnly))
                .serve_with_incoming(tokio_stream::wrappers::UnixListenerStream::new(listener)),
        );
        assert_eq!(
            aprssend(&urf::dial::Address::Unix(socket)).await,
            vec![Response::Output(
                "*** APRSSEND: the APRS daemon is configured to receive only\n".into()
            )]
        );
    }

    #[tokio::test]
    async fn wp_says_that_userd_did_not_answer() {
        let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
        let handles = WpHandles { wp: userd_client::Client::at(&nowhere).wp };
        let mut stack = CommandStack::new(vec![Box::new(DefinitionsParser::<WpCommands>::new(
            Binding::compiled_in(WP),
            handles,
        ))]);
        for line in ["wp", "wp k1abc"] {
            assert_eq!(
                stack.dispatch(line, &mut test_state()).await,
                vec![Response::Output(
                    "*** WP: userd: No such file or directory (os error 2)\n".into()
                )],
                "{line}"
            );
        }
    }

    #[tokio::test]
    async fn the_status_commands_are_worth_their_text() {
        let (shared, cancel) = crate::test_util::spawn_station();
        std::mem::forget(cancel);
        let handles = WpHandles { wp: shared.users.wp.clone() };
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
        let summary = crate::commands::cmd_wp(&shared.users.wp, None).await.unwrap().format();
        assert_eq!(stack.dispatch("wp", &mut state).await, vec![Response::Output(summary)]);
        let looked_up = crate::commands::cmd_wp(
            &shared.users.wp,
            Some(&station::Callsign::of("K1ABC").unwrap()),
        )
        .await
        .unwrap()
        .format();
        assert_eq!(stack.dispatch("wp k1abc", &mut state).await, vec![Response::Output(looked_up)]);
    }
}
