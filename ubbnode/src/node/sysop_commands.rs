// SPDX-License-Identifier: ISC

//! The sysop's commands, which bind `definitions/sysop.kdl` to
//! SysopCommands.  They are pushed onto the stack only once the caller has
//! proved to be the sysop, so nobody else can run them.
//!
//! Design: [command-definitions](/docs/ubbnode/design/command-definitions.md)
//!
//! These commands act only on the station's sessions and stores: mail
//! housekeeping, forwarding statistics, connect text, and messages to a
//! session.  There are none for administering packetd (ports, routes,
//! links, TNC parameters).

use crate::definitions::Binding;
use crate::definitions::parsed_once;

use crate::definitions::Diagnostic;

use crate::definitions::Invocation;

use crate::command::eval::Commands;
use crate::command::eval::Evaluated;
use crate::command::format::ResponseFormat;
use crate::definitions::ValueType;
use crate::definitions::bind::Bound;
use crate::definitions::bind::Reads;
use crate::definitions::bind::Signature;
use crate::session::State;
use async_trait::async_trait;
use bstr::BString;
use urf_mail::octets;

/// The definitions of the sysop's commands.
pub(crate) const DEFINITIONS: &str = include_str!("definitions/sysop.kdl");

parsed_once! {
    /// The definitions, parsed once per process.
    pub(crate) fn definitions() -> Binding<SysopCommands> = DEFINITIONS;
}

/// What the sysop's commands run against.
#[derive(Clone)]
pub(crate) struct SysopHandles {
    pub config: std::sync::Arc<urf_config::Config>,
    pub sessions: userd_client::sessions::Sessions,
    pub hadr: messagesd_client::hadr::Handle,
    pub forward: messagesd_client::forward::Handle,
    pub aprs: Option<super::service_commands::AprsHandles>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SysopCommands {
    ConnectText,
    /// Send text to a session, numbered as in USERS.
    Say {
        which: usize,
        text: BString,
    },
    Maintenance,
    ForwardStats,
}

const SIGNATURES: &[Signature] = &[
    Signature { operation: "ctext", params: &[], quals: &[] },
    Signature { operation: "maint", params: &[], quals: &[] },
    Signature { operation: "fwdstat", params: &[], quals: &[] },
    Signature {
        operation: "send",
        params: &[
            Reads::required("session", ValueType::Int),
            Reads::required("text", ValueType::Text),
        ],
        quals: &[],
    },
];

impl Bound for SysopCommands {
    const NAME: &'static str = "SysopCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "ctext" => Ok(Self::ConnectText),
            "maint" => Ok(Self::Maintenance),
            "fwdstat" => Ok(Self::ForwardStats),
            "send" => Ok(Self::Say {
                which: usize::try_from(bound.int("session")?).unwrap_or(0),
                text: bound.text("text")?,
            }),
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

#[async_trait]
impl Commands for SysopCommands {
    type Context = SysopHandles;

    async fn run(
        self,
        context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::ConnectText => {
                Ok(Evaluated::text(crate::commands::cmd_ctext(&context.config).format()))
            }
            Self::Maintenance => {
                Ok(Evaluated::text(match context.forward.run_housekeeping().await {
                    Ok(stats) if stats.is_complete() => {
                        format!("Housekeeping complete: {stats}\n")
                    }
                    Ok(stats) => format!("Housekeeping incomplete: {stats}\n"),
                    Err(e) => format!("Housekeeping error: {e}\n"),
                }))
            }
            Self::ForwardStats => Ok(Evaluated::text(if context.config.mail().is_some() {
                match crate::commands::cmd_fwdstat(&context.config, &context.hadr).await {
                    Ok(stats) => stats.format(),
                    Err(e) => format!("*** FWDSTAT: {e}\n").into(),
                }
            } else {
                format!("{}\n", crate::command::error::MailDisabled).into()
            })),
            Self::Say { which, text: said } => {
                let listed = match context.sessions.list().await {
                    Ok(listed) => listed,
                    Err(e) => return Ok(Evaluated::text(format!("*** SEND: {e}\n"))),
                };
                let Some(session) = which.checked_sub(1).and_then(|at| listed.get(at)) else {
                    return Ok(Evaluated::text(format!("*** SEND: there is no session {which}\n")));
                };
                let user = session.caller;
                // The notice is on a line of its own, so that it does not
                // land in the middle of what the user is typing, and names
                // the station, so that they know who is talking to them.
                let notice =
                    octets::between(&format!("\n*** {}: ", context.config.station.id), said, "\n");
                Ok(Evaluated::text(match context.sessions.tell(session.number, &notice).await {
                    Ok(()) => format!("Told {user}.\n"),
                    Err(e) => format!("*** SEND: {user}: {e}\n"),
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::definitions_parser::DefinitionsParser;
    use crate::command::stack::CommandStack;
    use crate::definitions::Definitions;
    use crate::node::text_ui::Response;
    use crate::test_util::opening;
    use crate::test_util::test_state;

    fn sysop_stack() -> (CommandStack, std::sync::Arc<urf_config::Config>) {
        sysop_stack_over(userd::test_util::sessions())
    }

    /// The sysop's stack with the given session table, so that a test can
    /// see what reaches a session.
    fn sysop_stack_over(
        sessions: userd_client::sessions::Sessions,
    ) -> (CommandStack, std::sync::Arc<urf_config::Config>) {
        let messagesd = messagesd::test_util::served().client;
        stack_of(urf_config::testing::config(), sessions, &messagesd)
    }

    fn stack_of(
        config: urf_config::Config,
        sessions: userd_client::sessions::Sessions,
        messagesd: &messagesd_client::Client,
    ) -> (CommandStack, std::sync::Arc<urf_config::Config>) {
        let config = std::sync::Arc::new(config);
        let handles = SysopHandles {
            aprs: None,
            config: std::sync::Arc::clone(&config),
            sessions,
            hadr: messagesd.hadr.clone(),
            forward: messagesd.forward(),
        };
        let parser =
            DefinitionsParser::<SysopCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
        (CommandStack::new(vec![Box::new(parser)]), config)
    }

    /// SEND sends text to a session, numbered as in USERS.
    #[tokio::test]
    async fn send_says_something_to_a_session_and_names_who_said_it() {
        let (mut stack, _config) = sysop_stack();
        let mut state = test_state();

        // Nobody is on yet.
        assert_eq!(
            stack.dispatch("SEND 1 hello", &mut state).await,
            vec![Response::Output("*** SEND: there is no session 1\n".into())]
        );

        let sessions = userd::test_util::sessions();
        let mut w1aw = sessions.open(&opening("W1AW", Some(7))).await.unwrap();
        let (mut stack, _config) = sysop_stack_over(sessions);

        assert_eq!(
            stack.dispatch("SEND 1 call from VK2DOT?", &mut state).await,
            vec![Response::Output("Told W1AW.\n".into())]
        );
        assert_eq!(
            w1aw.told.next().await.unwrap(),
            Some("\n*** N7LEM: call from VK2DOT?\n".into()),
            "a line of its own, naming the station that said it"
        );
        assert_eq!(
            stack.dispatch(b"SEND 1 Tr\xE8s bien", &mut state).await,
            vec![Response::Output("Told W1AW.\n".into())]
        );
        assert_eq!(w1aw.told.next().await.unwrap(), Some(b"\n*** N7LEM: Tr\xE8s bien\n".into()));
        assert_eq!(
            stack.dispatch("SEND 2 hello", &mut state).await,
            vec![Response::Output("*** SEND: there is no session 2\n".into())]
        );
    }

    #[tokio::test]
    async fn send_says_that_userd_did_not_give_the_sessions() {
        let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
        let (mut stack, _config) = sysop_stack_over(userd_client::sessions::Sessions::at(&nowhere));
        let mut state = test_state();

        assert_eq!(
            stack.dispatch("SEND 1 hello", &mut state).await,
            vec![Response::Output(
                "*** SEND: userd: No such file or directory (os error 2)\n".into()
            )]
        );
    }

    #[tokio::test]
    async fn fwdstat_says_that_messagesd_did_not_give_the_destinations() {
        let nowhere = urf::dial::Address::Unix("/nonexistent/messagesd.sock".into());
        let config = urf_config::testing::config_with_bbs();
        let messagesd = messagesd_client::Client::at(&nowhere);
        let (mut stack, _config) = stack_of(config, userd::test_util::sessions(), &messagesd);
        assert_eq!(
            stack.dispatch("FWDSTAT", &mut test_state()).await,
            vec![Response::Output(
                "*** FWDSTAT: messagesd: No such file or directory (os error 2)\n".into()
            )]
        );
    }

    #[test]
    fn the_definitions_are_held_to_the_command_set() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        assert_eq!(defs.binds(), Some("SysopCommands"));
        assert_eq!(defs.aligned_with(SysopCommands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["GETPORTCTEXT", "MAINT", "FWDSTAT", "SEND"]);
        assert_eq!(defs.command("getportc").unwrap().bind, "ctext");
        assert!(defs.command("montofile").is_none() && defs.command("monto").is_none());
        assert_eq!(defs.command("fwds").unwrap().name, "FWDSTAT");
        assert!(defs.command("maint").is_some() && defs.command("main").is_none());
        assert!(defs.help().iter().all(|e| e.category == "Sysop"));
    }

    #[tokio::test]
    async fn the_sysop_commands_are_worth_their_text() {
        let (mut stack, config) = sysop_stack();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch("maint", &mut state).await,
            vec![Response::Output(
                "Housekeeping complete: expired=0, ndr=0, purged=0, bids_removed=0\n".into()
            )]
        );
        assert_eq!(
            stack.dispatch("fwdstat", &mut state).await,
            vec![Response::Output(format!("{}\n", crate::command::error::MailDisabled).into())]
        );
        assert_eq!(
            stack.dispatch("getportctext", &mut state).await,
            vec![Response::Output(crate::commands::cmd_ctext(&config).format())]
        );
    }
}
