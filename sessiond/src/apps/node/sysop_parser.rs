// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! The sysop's commands, defined in `definitions/sysop.kdl` and
//! pushed onto the stack only after PASSWORD succeeds, so sysop
//! privilege is the stack's composition, not a flag.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)
//!
//! Has only the commands that act on session-server state: monitor
//! capture, mail housekeeping, forwarding statistics, and connect
//! text.  Engine administration (ports, routes, links, TNC
//! parameters) returns with the protocol engine's gRPC surface;
//! ubpq's success-printing stubs for those commands were left
//! behind deliberately.

use std::sync::Arc;

use tokio::sync::broadcast;

use super::definitions_parser::DefinitionsParser;
use crate::apps::command::definitions::{Definitions, Diagnostic, Value};
use crate::apps::command::eval::{Evaluated, Operation};
use crate::apps::format::ResponseFormat;
use crate::core::monitor::MonitorFrame;
use crate::core::services::forward::ForwardHandle;
use crate::types::station;

/// The sysop's commands, as definitions.
pub(crate) const DEFINITIONS: &str = include_str!("definitions/sysop.kdl");

fn text(text: String) -> Result<Evaluated, Diagnostic> {
    Ok(Evaluated::value(Value::Text(text)))
}

/// Toggle monitor-to-file.  Returns the new enabled state.
fn toggle_mon_to_file(
    config: &'static station::Config,
    monitor_tx: &broadcast::Sender<MonitorFrame>,
    monitor_file_cancel: &std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>,
) -> bool {
    use crate::core::monitor::spawn_monitor_to_file;

    let mut guard = monitor_file_cancel.lock().unwrap();
    if let Some(token) = guard.take() {
        token.cancel();
        log::info!("MONTOFILE: monitor-to-file disabled");
        false
    } else {
        let log_dir = std::path::PathBuf::from(&config.storage.data_dir);
        let cancel = tokio_util::sync::CancellationToken::new();
        let child = spawn_monitor_to_file(monitor_tx, log_dir, cancel);
        *guard = Some(child);
        log::info!("MONTOFILE: monitor-to-file enabled");
        true
    }
}

/// The definitions parser for the sysop's commands, pushed after
/// PASSWORD succeeds.
pub(crate) fn parser(
    config: &'static station::Config,
    hadr: crate::store::hadr::Handle,
    monitor_tx: broadcast::Sender<MonitorFrame>,
    forward: Option<ForwardHandle>,
    monitor_file_cancel: Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
) -> DefinitionsParser {
    let maint = Operation::query(move |_| {
        let forward = forward.clone();
        async move {
            text(match forward {
                Some(fwd) => match fwd.run_housekeeping().await {
                    Ok(stats) => format!("Housekeeping complete: {stats}\n"),
                    Err(e) => format!("Housekeeping error: {e}\n"),
                },
                None => "Housekeeping error: Mail disabled\n".to_owned(),
            })
        }
    });
    DefinitionsParser::new(
        Definitions::parse(DEFINITIONS).expect("the sysop definitions are checked by their test"),
    )
    .on(
        "GETPORTCTEXT",
        Operation::sync(move |_, _| text(crate::apps::commands::cmd_ctext(config).format())),
    )
    .on(
        "MONTOFILE",
        Operation::sync(move |_, _| {
            let enabled = toggle_mon_to_file(config, &monitor_tx, &monitor_file_cancel);
            text(format!("Monitor to file: {}\n", if enabled { "ON" } else { "OFF" }))
        }),
    )
    .on("MAINT", maint)
    .on(
        "FWDSTAT",
        Operation::sync(move |_, _| {
            text(if config.mail().is_some() {
                crate::apps::commands::cmd_fwdstat(config, &hadr).format()
            } else {
                format!("{}\n", crate::apps::command::error::MailDisabled)
            })
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::node::command::CommandStack;
    use crate::apps::node::text_ui::Response;
    use crate::apps::session::State;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), false, id)
    }

    fn sysop_stack() -> (CommandStack, &'static station::Config) {
        let config = crate::test_util::test_config();
        let config = Box::leak(Box::new(config));
        let (_profiles, _wp, hadr, _mheard, _messages) =
            crate::store::open_stores(config).expect("open test stores");
        let (monitor_tx, _) = tokio::sync::broadcast::channel(16);
        let parser = parser(config, hadr, monitor_tx, None, Arc::new(std::sync::Mutex::new(None)));
        (CommandStack::new(vec![Box::new(parser)]), config)
    }

    #[test]
    fn the_definitions_name_the_sysop_commands() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["GETPORTCTEXT", "MONTOFILE", "MAINT", "FWDSTAT"]);
        assert_eq!(defs.command("getportc").unwrap().name, "GETPORTCTEXT");
        assert_eq!(defs.command("monto").unwrap().name, "MONTOFILE");
        assert_eq!(defs.command("fwds").unwrap().name, "FWDSTAT");
        assert!(defs.command("maint").is_some() && defs.command("main").is_none());
        assert!(defs.help().iter().all(|e| e.category == "Sysop"));
    }

    #[tokio::test]
    async fn the_sysop_commands_are_worth_their_text() {
        let (mut stack, config) = sysop_stack();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch(&[], "montofile", &mut state).await,
            vec![Response::Output("Monitor to file: ON\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch(&[], "monto", &mut state).await,
            vec![Response::Output("Monitor to file: OFF\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch(&[], "maint", &mut state).await,
            vec![Response::Output("Housekeeping error: Mail disabled\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch(&[], "fwdstat", &mut state).await,
            vec![
                Response::Output(format!("{}\n", crate::apps::command::error::MailDisabled)),
                Response::Prompt
            ]
        );
        assert_eq!(
            stack.dispatch(&[], "getportctext", &mut state).await,
            vec![
                Response::Output(crate::apps::commands::cmd_ctext(config).format()),
                Response::Prompt
            ]
        );
    }
}
