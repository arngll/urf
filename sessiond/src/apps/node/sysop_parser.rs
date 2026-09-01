// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Sysop command parser.
//!
//! Design: [composable-commands](/docs/design/composable-commands.md)
//!
//! Only pushed onto the command stack after PASSWORD authentication
//! succeeds — sysop privilege is structural, not a flag check.
//!
//! Carries only commands that act on session-server state: monitor
//! capture, mail housekeeping, forwarding statistics, and connect
//! text.  Engine administration (ports, routes, links, TNC
//! parameters) returns with the protocol engine's gRPC surface;
//! ubpq's success-printing stubs for those commands were left
//! behind deliberately.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::broadcast;

use crate::core::monitor::MonitorFrame;
use crate::core::services::forward::ForwardHandle;
use crate::types::config::StationConfig;

use super::command::{CommandParser, HelpEntry};
use super::lex::Token;
use super::text_ui::Response;
use crate::apps::format::ResponseFormat;
use crate::apps::session::State;

/// Sysop command parser — only present after PASSWORD authentication.
pub(crate) struct SysopParser {
    config: &'static StationConfig,
    hadr: crate::store::hadr::Handle,
    monitor_tx: broadcast::Sender<MonitorFrame>,
    forward: Option<ForwardHandle>,
    monitor_file_cancel: Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
}

impl SysopParser {
    /// Create a sysop parser with injected handles.
    pub(crate) fn new(
        config: &'static StationConfig,
        hadr: crate::store::hadr::Handle,
        monitor_tx: broadcast::Sender<MonitorFrame>,
        forward: Option<ForwardHandle>,
        monitor_file_cancel: Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
    ) -> Self {
        Self { config, hadr, monitor_tx, forward, monitor_file_cancel }
    }

    /// Format a fallible result as a response.
    fn format_fallible<T: ResponseFormat, E: std::fmt::Display>(
        result: Result<T, E>,
    ) -> Vec<Response> {
        match result {
            Ok(data) => vec![Response::Output(data.format()), Response::Prompt],
            Err(e) => vec![Response::Output(format!("{e}\n")), Response::Prompt],
        }
    }

    /// Toggle monitor-to-file. Returns the new enabled state.
    fn toggle_mon_to_file(&self) -> bool {
        use crate::core::monitor::spawn_monitor_to_file;

        let mut guard = self.monitor_file_cancel.lock().unwrap();
        if let Some(token) = guard.take() {
            token.cancel();
            log::info!("MONTOFILE: monitor-to-file disabled");
            false
        } else {
            let log_dir = std::path::PathBuf::from(&self.config.storage.data_dir);
            let cancel = tokio_util::sync::CancellationToken::new();
            let child = spawn_monitor_to_file(&self.monitor_tx, log_dir, cancel);
            *guard = Some(child);
            log::info!("MONTOFILE: monitor-to-file enabled");
            true
        }
    }
}

#[async_trait]
impl CommandParser for SysopParser {
    async fn dispatch(
        &mut self,
        tokens: &[Token],
        _original: &str,
        _state: &mut State,
    ) -> Option<Vec<Response>> {
        match &tokens[0] {
            // ── Connect text ─────────────────────────────────────
            Token::GetPortCtext => {
                let text = crate::apps::commands::cmd_ctext(self.config).format();
                Some(vec![Response::Output(text), Response::Prompt])
            }

            // ── Monitoring ───────────────────────────────────────
            Token::MonToFile => {
                let enabled = self.toggle_mon_to_file();
                let text = format!("Monitor to file: {}\n", if enabled { "ON" } else { "OFF" });
                Some(vec![Response::Output(text), Response::Prompt])
            }

            // ── Maintenance ──────────────────────────────────────
            Token::Maint => {
                let text = if let Some(fwd) = &self.forward {
                    match fwd.run_housekeeping().await {
                        Ok(stats) => format!("Housekeeping complete: {stats}\n"),
                        Err(e) => format!("Housekeeping error: {e}\n"),
                    }
                } else {
                    "Housekeeping error: Mail disabled\n".into()
                };
                Some(vec![Response::Output(text), Response::Prompt])
            }
            Token::FwdStat => {
                let result = if self.config.mail.is_some() {
                    Ok(crate::apps::commands::cmd_fwdstat(self.config, &self.hadr))
                } else {
                    Err(crate::apps::command::error::MailDisabled)
                };
                Some(Self::format_fallible(result))
            }

            // ── Not ours ─────────────────────────────────────────
            _ => None,
        }
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        vec![
            HelpEntry::new("CTEXT", "Show connection text", "Sysop"),
            HelpEntry::new("FWDSTAT", "Forwarding statistics", "Sysop"),
            HelpEntry::new("MAINT", "Run housekeeping", "Sysop"),
            HelpEntry::new("MONTOFILE", "Toggle monitor-to-file", "Sysop"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::station;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), false, id)
    }

    fn make_sysop_parser() -> SysopParser {
        let config = crate::test_util::test_config();
        let config = Box::leak(Box::new(config));
        let (_profiles, _wp, hadr, _mheard, _messages) =
            crate::store::open_stores(config).expect("open test stores");

        let (monitor_tx, _) = tokio::sync::broadcast::channel(16);

        SysopParser::new(config, hadr, monitor_tx, None, Arc::new(std::sync::Mutex::new(None)))
    }

    #[tokio::test]
    async fn unknown_returns_none() {
        let mut parser = make_sysop_parser();
        let mut state = test_state();
        let tokens = vec![Token::Bye];
        let result = parser.dispatch(&tokens, "bye", &mut state).await;
        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn engine_admin_commands_fall_through() {
        // RESTART, PORTVAL, ROUTES etc. are engine-side; the sysop
        // parser no longer claims them, so they reach the unknown-
        // command handler instead of printing fake success.
        let mut parser = make_sysop_parser();
        let mut state = test_state();
        for token in [Token::Restart, Token::PortVal, Token::Routes, Token::Kiss] {
            let result = parser.dispatch(&[token], "x", &mut state).await;
            assert_eq!(result, None);
        }
    }

    #[tokio::test]
    async fn montofile_toggles() {
        let mut parser = make_sysop_parser();
        let mut state = test_state();
        let tokens = vec![Token::MonToFile];
        let result = parser.dispatch(&tokens, "montofile", &mut state).await.unwrap();
        assert!(matches!(&result[0], Response::Output(s) if s.contains("Monitor to file")));
    }

    #[tokio::test]
    async fn fwdstat_returns_output() {
        let mut parser = make_sysop_parser();
        let mut state = test_state();
        let tokens = vec![Token::FwdStat];
        let result = parser.dispatch(&tokens, "fwdstat", &mut state).await.unwrap();
        // Mail is disabled in test config, so expect an error message.
        assert!(matches!(&result[0], Response::Output(_)));
    }

    #[test]
    fn help_entries_nonempty() {
        let parser = make_sysop_parser();
        let entries = parser.help_entries();
        assert!(!entries.is_empty());
        assert!(entries.iter().any(|e| e.command == "MAINT"));
        assert!(entries.iter().any(|e| e.command == "MONTOFILE"));
        assert!(entries.iter().all(|e| e.category == "Sysop"));
    }
}
