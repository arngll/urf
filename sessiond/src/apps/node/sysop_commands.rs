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

use std::sync::Arc;

use tokio::sync::broadcast;

use crate::apps::command::definitions::{Diagnostic, Invocation, Value};
use crate::apps::command::eval::{Bound, BoxFuture, Commands, Evaluated, Signature};
use crate::apps::format::ResponseFormat;
use crate::apps::session::State;
use crate::core::monitor::MonitorFrame;
use crate::core::services::forward::ForwardHandle;
use crate::types::station;

/// The sysop's commands, as definitions.
pub(crate) const DEFINITIONS: &str = include_str!("definitions/sysop.kdl");

/// What the sysop's commands run against.
pub struct SysopHandles {
    pub config: &'static station::Config,
    pub hadr: crate::store::hadr::Handle,
    pub monitor_tx: broadcast::Sender<MonitorFrame>,
    pub forward: Option<ForwardHandle>,
    pub monitor_file_cancel: Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SysopCommands {
    ConnectText,
    MonitorToFile,
    Maintenance,
    ForwardStats,
}

const SIGNATURES: &[Signature] = &[
    Signature { operation: "ctext", params: &[], quals: &[] },
    Signature { operation: "monitor-to-file", params: &[], quals: &[] },
    Signature { operation: "maint", params: &[], quals: &[] },
    Signature { operation: "fwdstat", params: &[], quals: &[] },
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
            other => Err(Diagnostic::Unknown(other.to_owned())),
        }
    }
}

impl Commands for SysopCommands {
    type Context = SysopHandles;

    fn run<'a>(
        self,
        context: &'a mut Self::Context,
        _state: &'a mut State,
    ) -> BoxFuture<'a, Result<Evaluated, Diagnostic>> {
        Box::pin(async move {
            match self {
                Self::ConnectText => {
                    text(crate::apps::commands::cmd_ctext(context.config).format())
                }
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
            }
        })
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
        let config = crate::test_util::test_config();
        let config = Box::leak(Box::new(config));
        let (_profiles, _wp, hadr, _mheard, _messages) =
            crate::store::open_stores(config).expect("open test stores");
        let (monitor_tx, _) = tokio::sync::broadcast::channel(16);
        let handles = SysopHandles {
            config,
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
        (CommandStack::new(vec![Box::new(parser)]), config)
    }

    #[test]
    fn the_definitions_are_held_to_the_command_set() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        assert_eq!(defs.binds(), Some("SysopCommands"));
        assert_eq!(defs.aligned_with(SysopCommands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["GETPORTCTEXT", "MONTOFILE", "MAINT", "FWDSTAT"]);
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
            vec![Response::Output("Monitor to file: ON\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch("monto", &mut state).await,
            vec![Response::Output("Monitor to file: OFF\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch("maint", &mut state).await,
            vec![Response::Output("Housekeeping error: Mail disabled\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch("fwdstat", &mut state).await,
            vec![
                Response::Output(format!("{}\n", crate::apps::command::error::MailDisabled)),
                Response::Prompt
            ]
        );
        assert_eq!(
            stack.dispatch("getportctext", &mut state).await,
            vec![
                Response::Output(crate::apps::commands::cmd_ctext(config).format()),
                Response::Prompt
            ]
        );
    }
}
