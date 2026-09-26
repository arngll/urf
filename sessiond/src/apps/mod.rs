// SPDX-License-Identifier: MIT

//! Application layer for noded.
//!
//! - Shared auth/session layer used by all interactive servers
//! - HTTP web UI: Status pages via axum
//! - Telnet server: Async TCP access
//! - SSH server: Secure shell access via russh
//!
//! The application-side store/service groupings and the
//! [`app_modes`] registry assembly live here at the application
//! root — the embryonic composition root of the application binary
//! the session daemon will eventually spawn.
//! Design: [session-daemon](/docs/design/session-daemon.md)

pub mod auth;
pub(crate) mod bbs;
pub(crate) mod command;
pub(crate) mod commands;
pub mod finger;
pub mod format;
pub mod forward;
pub mod ftp;
pub mod http;
pub mod imap;
pub mod isp;
pub(crate) mod mail_admin;
pub mod nntp;
pub(crate) mod node;
pub mod pop3;
pub(crate) mod radio;
pub mod relay;
pub(crate) mod rhp;
pub mod serve;
pub mod session;
pub mod session_router;
pub mod smtp;
pub(crate) mod ssh;
pub(crate) mod telnet;
pub mod terminals;
pub mod tls;
pub(crate) mod tty;
pub mod upnp;
pub(crate) mod webconfig;
pub(crate) mod webmail;

#[cfg(test)]
pub(crate) mod test_helpers;

use crate::core::services::chat as chat_service;
use crate::core::services::convers as convers_service;
use crate::core::services::forward::ForwardHandle;
use crate::mail::BbsConfig;
use crate::store::{message as message_store, mheard as mheard_store};

use session::mode::{AppModeFactory, AppModeFuture, AppModes, EngineHandles, Kind, StationView};

// ── Application sub-structs ──────────────────────────────────────
//
// Design: [maker-decomposition](/docs/design/maker-decomposition.md)

/// Data store handles.
///
/// Application-side grouping shared by the mode factories and
/// [`HttpState`](http::HttpState).
#[derive(Clone)]
pub struct StoreHandles {
    pub messages: message_store::Handle,
    pub profiles: crate::store::profile::Handle,
    pub wp: crate::store::wp::Handle,
    pub hadr: crate::store::hadr::Handle,
    pub mheard: mheard_store::Handle,
}

/// Optional service handles — present when the service is configured.
#[derive(Clone, Default)]
pub struct ServiceHandles {
    pub forward: Option<ForwardHandle>,
    pub chat: Option<chat_service::Handle>,
    pub convers: Option<convers_service::Handle>,
    pub aprs: Option<uaprsd::client::Client>,
    pub bbs_config: Option<BbsConfig>,
}

impl ServiceHandles {
    /// The forward task and the BBS configuration, when both are there:
    /// a BBS that cannot route what it is given would swallow mail.
    pub(crate) fn bbs(&self) -> Option<(ForwardHandle, BbsConfig)> {
        self.forward.clone().zip(self.bbs_config.clone())
    }
}

// ── Application mode registry assembly ───────────────────────────

/// Chat message channel capacity for one user's chat session.
const CHAT_MESSAGE_CHANNEL_CAPACITY: usize = 64;

/// Chat input channel capacity (user → engine bridge).
const CHAT_INPUT_CHANNEL_CAPACITY: usize = 32;

/// How much the conference holds for one caller before it waits.
const CONVERS_SAID_CHANNEL_CAPACITY: usize = 64;

/// How much one caller may have typed and not yet been read.
const CONVERS_TYPED_CHANNEL_CAPACITY: usize = 32;

/// Assemble the application mode registry.
///
/// Registers one factory per configured application: Node always
/// (the mandatory baseline), BBS when it is configured and the forward
/// task runs, Chat
/// when the chat engine is running.  The binary hands the result to
/// every transport that runs sessions.
pub fn app_modes(
    station: &StationView,
    engine: &EngineHandles,
    stores: &StoreHandles,
    services: &ServiceHandles,
    auth: &auth::AuthService,
) -> AppModes {
    let mut modes = AppModes::new();
    modes.register(Kind::Node, node::mode::factory(station, engine, stores, services, auth));
    match services.bbs() {
        Some((forward, config)) => {
            modes.register(Kind::Bbs, bbs::mode::factory(stores, forward, config, auth.clone()));
        }
        None if services.bbs_config.is_some() => {
            log::error!(
                "the BBS is configured but the forward task is not running, so it is not offered: \
                 a BBS that cannot route what it is given would swallow mail"
            );
        }
        None => {}
    }
    if let Some(chat) = services.chat.clone() {
        modes.register(Kind::Chat, chat_mode_factory(chat));
    }
    if let Some(convers) = services.convers.clone() {
        modes.register(Kind::Convers, convers_mode_factory(convers));
    }
    modes
}

/// Build the conference-mode factory.
///
/// The factory joins the conference for this session and spawns the
/// bridge that gives it what the operator types, telling it they are
/// gone when the mode is dropped.
fn convers_mode_factory(convers: convers_service::Handle) -> AppModeFactory {
    use session::mode::convers::ConversMode;
    use tokio::sync::mpsc;

    Box::new(move |_state| -> AppModeFuture {
        let convers = convers.clone();
        Box::pin(async move {
            let (said_tx, said_rx) = mpsc::channel(CONVERS_SAID_CHANNEL_CAPACITY);
            let id = convers.arrived(said_tx).await?;

            let (typed_tx, mut typed_rx) = mpsc::channel::<Vec<u8>>(CONVERS_TYPED_CHANNEL_CAPACITY);
            tokio::spawn(async move {
                while let Some(line) = typed_rx.recv().await {
                    convers.arrival(id, line).await;
                }
                convers.left(id).await;
            });

            Some(Box::new(ConversMode::new(said_rx, typed_tx)) as Box<dyn session::mode::Mode>)
        })
    })
}

/// Build the chat-mode factory.
///
/// The factory performs the async chat join for the session's
/// callsign and spawns a bridge task that forwards user input via
/// [`chat_service::Handle::user_input`] and performs
/// [`user_logout`](chat_service::Handle::user_logout) when the input
/// channel closes (the `ChatMode` was dropped).  Returns `None` when
/// the chat task is gone.
fn chat_mode_factory(chat: chat_service::Handle) -> AppModeFactory {
    use session::mode::chat::ChatMode;
    use tokio::sync::mpsc;

    Box::new(move |state| -> AppModeFuture {
        let chat = chat.clone();
        let id = state.id.clone();
        Box::pin(async move {
            let (chat_tx, chat_rx) = mpsc::channel(CHAT_MESSAGE_CHANNEL_CAPACITY);
            let (user_id, welcome) =
                match chat.user_login(id.clone(), id.to_string(), chat_tx).await {
                    Ok(joined) => joined,
                    Err(chat_service::ChatError::Refused(why)) => {
                        return Some(Box::new(session::mode::ErrorStub::new(
                            why,
                            Some(session::mode::Next::Node),
                        )) as Box<dyn session::mode::Mode>);
                    }
                    Err(chat_service::ChatError::Gone) => return None,
                };

            let (input_tx, mut input_rx) = mpsc::channel::<String>(CHAT_INPUT_CHANNEL_CAPACITY);
            tokio::spawn(async move {
                while let Some(line) = input_rx.recv().await {
                    let _ = chat.user_input(user_id, line).await;
                }
                chat.user_logout(user_id).await;
            });

            let greeting = (!welcome.is_empty()).then_some(welcome);
            Some(Box::new(ChatMode::new(chat_rx, input_tx, greeting))
                as Box<dyn session::mode::Mode>)
        })
    })
}
