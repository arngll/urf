// SPDX-License-Identifier: MIT

//! The sysop's commands, `definitions/sysop.kdl` bound to
//! SysopCommands and pushed onto the stack only after PASSWORD
//! succeeds, so sysop privilege is the stack's composition, not a
//! flag.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)
//!
//! Has only the commands that act on session-server state: monitor
//! capture, mail housekeeping, forwarding statistics, and connect
//! text.  Engine administration (ports, routes, links, TNC
//! parameters) returns with the protocol engine's gRPC surface;
//! the old tree's success-printing stubs for those commands were left
//! behind deliberately.

use crate::apps::command::definitions::Definitions;
use std::sync::Arc;
use std::sync::LazyLock;

use tokio::sync::broadcast;

use crate::apps::command::definitions::{Diagnostic, Invocation, Value, ValueType};
use crate::apps::command::eval::{Bound, Commands, Evaluated, Reads, Signature};
use crate::apps::format::ResponseFormat;
use crate::apps::session::State;
use crate::core::monitor::MonitorFrame;
use crate::core::services::forward::ForwardHandle;
use crate::types::station;
use async_trait::async_trait;

/// The sysop's commands, as definitions.
pub(crate) const DEFINITIONS: &str = include_str!("definitions/sysop.kdl");

/// The definitions, parsed once for the binary.
pub(crate) fn definitions() -> &'static Definitions {
    static PARSED: LazyLock<Definitions> =
        LazyLock::new(|| Definitions::parse(DEFINITIONS).expect("checked by their test"));
    &PARSED
}

/// What the sysop's commands run against.
pub struct SysopHandles {
    pub config: &'static station::Config,
    pub sessions: crate::core::sessions::SessionsView,
    pub hadr: crate::store::hadr::Handle,
    pub monitor_tx: broadcast::Sender<MonitorFrame>,
    pub forward: Option<ForwardHandle>,
    pub monitor_file_cancel: Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SysopCommands {
    ConnectText,
    /// Say something to a session, as USERS numbers them.
    Say {
        which: usize,
        text: String,
    },
    MonitorToFile,
    Maintenance,
    ForwardStats,
}

const SIGNATURES: &[Signature] = &[
    Signature { operation: "ctext", params: &[], quals: &[] },
    Signature { operation: "monitor-to-file", params: &[], quals: &[] },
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

fn text(text: String) -> Result<Evaluated, Diagnostic> {
    Ok(Evaluated::value(Value::Text(text)))
}

/// Toggle monitor-to-file.  Returns the new enabled state.
fn toggle_mon_to_file(handles: &SysopHandles) -> bool {
    use crate::core::monitor::spawn_monitor_to_file;

    let mut guard = handles.monitor_file_cancel.lock().unwrap();
    if let Some(token) = guard.take() {
        token.cancel();
        log::info!("MONTOFILE: monitor-to-file disabled");
        false
    } else {
        let log_dir = std::path::PathBuf::from(&handles.config.storage.data_dir);
        let cancel = tokio_util::sync::CancellationToken::new();
        let child = spawn_monitor_to_file(&handles.monitor_tx, log_dir, cancel);
        *guard = Some(child);
        log::info!("MONTOFILE: monitor-to-file enabled");
        true
    }
}

impl Bound for SysopCommands {
    const NAME: &'static str = "SysopCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, _bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "ctext" => Ok(Self::ConnectText),
            "monitor-to-file" => Ok(Self::MonitorToFile),
            "maint" => Ok(Self::Maintenance),
            "fwdstat" => Ok(Self::ForwardStats),
            "send" => Ok(Self::Say {
                which: usize::try_from(_bound.int("session")?).unwrap_or(0),
                text: _bound.text("text")?,
            }),
            other => Err(Diagnostic::Unknown(other.to_owned())),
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
            Self::ConnectText => text(crate::apps::commands::cmd_ctext(context.config).format()),
            Self::MonitorToFile => {
                let enabled = toggle_mon_to_file(context);
                text(format!("Monitor to file: {}\n", if enabled { "ON" } else { "OFF" }))
            }
            Self::Maintenance => text(match &context.forward {
                Some(fwd) => match fwd.run_housekeeping().await {
                    Ok(stats) => format!("Housekeeping complete: {stats}\n"),
                    Err(e) => format!("Housekeeping error: {e}\n"),
                },
                None => "Housekeeping error: Mail disabled\n".to_owned(),
            }),
            Self::ForwardStats => text(if context.config.mail().is_some() {
                crate::apps::commands::cmd_fwdstat(context.config, &context.hadr).format()
            } else {
                format!("{}\n", crate::apps::command::error::MailDisabled)
            }),
            Self::Say { which, text: said } => {
                let tellable = context.sessions.tellable();
                let Some((key, user)) = which
                    .checked_sub(1)
                    .and_then(|at| tellable.get(at))
                    .map(|(key, user)| (*key, user.clone()))
                else {
                    return text(format!("*** SEND: there is no session {which}\n"));
                };
                // A line of its own, so it does not land in the
                // middle of what they are typing, and named, so
                // they know who is talking to them.
                let notice = format!(
                    "\n*** {}: {said}\n",
                    context
                        .config
                        .station
                        .id
                        .as_ref()
                        .map_or_else(|| "the node".to_owned(), ToString::to_string)
                );
                text(match context.sessions.tell(key, &notice).await {
                    Some(true) => format!("Told {user}.\n"),
                    Some(false) | None => format!("*** SEND: {user} has gone\n"),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::command::definitions::Definitions;
    use crate::apps::node::command::CommandStack;
    use crate::apps::node::definitions_parser::DefinitionsParser;
    use crate::apps::node::text_ui::Response;
    use crate::apps::session::Proven;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), Proven::nothing(), id)
    }

    fn sysop_stack() -> (CommandStack, &'static station::Config) {
        sysop_stack_over(crate::core::sessions::Sessions::new()).0
    }

    /// The sysop's stack over a session registry the test keeps, so it
    /// can put a session in it and see what reaches one.
    fn sysop_stack_over(
        sessions: crate::core::sessions::Sessions,
    ) -> ((CommandStack, &'static station::Config), crate::core::sessions::Sessions) {
        let config = crate::test_util::test_config();
        let config = Box::leak(Box::new(config));
        let (_profiles, _wp, hadr, _mheard, _messages) =
            crate::store::open_stores(config).expect("open test stores");
        let (monitor_tx, _) = tokio::sync::broadcast::channel(16);
        let handles = SysopHandles {
            config,
            sessions: sessions.view(),
            hadr,
            monitor_tx,
            forward: None,
            monitor_file_cancel: Arc::new(std::sync::Mutex::new(None)),
        };
        let parser = DefinitionsParser::<SysopCommands>::new(
            Definitions::parse(DEFINITIONS).unwrap(),
            handles,
        )
        .unwrap();
        ((CommandStack::new(vec![Box::new(parser)]), config), sessions)
    }

    /// SEND says something to a session, as USERS numbers them.
    ///
    /// The adopter of the notice path (usrv-vpx.4): what reaches a
    /// session here is what an offered call will reach one with.
    #[tokio::test]
    async fn send_says_something_to_a_session_and_names_who_said_it() {
        use crate::apps::session::mock_io::MockIo;
        use crate::core::sessions::{Origin, SessionRecord, Sessions};
        use crate::core::transport::Protocol;

        let sessions = Sessions::new();
        let ((mut stack, _config), sessions) = sysop_stack_over(sessions);
        let mut state = test_state();

        // Nobody is on yet.
        assert_eq!(
            stack.dispatch("SEND 1 hello", &mut state).await,
            vec![Response::Output("*** SEND: there is no session 1\n".into())]
        );

        let who = station::Id::parse("W1AW").unwrap();
        let key = sessions.inner().write().unwrap().insert(SessionRecord::new(
            who.clone(),
            who,
            Origin::Engine(Protocol::Ax25),
        ));
        let mut io = MockIo::new();
        let written = io.output_handle();
        sessions.inner().write().unwrap().get_mut(key).unwrap().tell =
            Some(std::sync::Arc::new(io.tty().writer()));

        assert_eq!(
            stack.dispatch("SEND 1 call from VK2DOT?", &mut state).await,
            vec![Response::Output("Told W1AW.\n".into())]
        );
        let said = String::from_utf8_lossy(&written.lock().unwrap().concat()).into_owned();
        assert_eq!(
            said, "\n*** N7LEM: call from VK2DOT?\n",
            "a line of its own, naming the station that said it"
        );
    }

    #[test]
    fn the_definitions_are_held_to_the_command_set() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        assert_eq!(defs.binds(), Some("SysopCommands"));
        assert_eq!(defs.aligned_with(SysopCommands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["GETPORTCTEXT", "MONTOFILE", "MAINT", "FWDSTAT", "SEND"]);
        assert_eq!(defs.command("getportc").unwrap().bind, "ctext");
        assert_eq!(defs.command("monto").unwrap().bind, "monitor-to-file");
        assert_eq!(defs.command("fwds").unwrap().name, "FWDSTAT");
        assert!(defs.command("maint").is_some() && defs.command("main").is_none());
        assert!(defs.help().iter().all(|e| e.category == "Sysop"));
    }

    #[tokio::test]
    async fn the_sysop_commands_are_worth_their_text() {
        let (mut stack, config) = sysop_stack();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch("montofile", &mut state).await,
            vec![Response::Output("Monitor to file: ON\n".into())]
        );
        assert_eq!(
            stack.dispatch("monto", &mut state).await,
            vec![Response::Output("Monitor to file: OFF\n".into())]
        );
        assert_eq!(
            stack.dispatch("maint", &mut state).await,
            vec![Response::Output("Housekeeping error: Mail disabled\n".into())]
        );
        assert_eq!(
            stack.dispatch("fwdstat", &mut state).await,
            vec![Response::Output(format!("{}\n", crate::apps::command::error::MailDisabled))]
        );
        assert_eq!(
            stack.dispatch("getportctext", &mut state).await,
            vec![Response::Output(crate::apps::commands::cmd_ctext(config).format())]
        );
    }
}
