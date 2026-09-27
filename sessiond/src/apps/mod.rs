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
        modes.register(Kind::Chat, chat_mode_factory(chat, stores.profiles.clone()));
    }
    if let Some(convers) = services.convers.clone() {
        modes.register(Kind::Convers, convers_mode_factory(convers.clone(), Entry::Node));
        modes.register(Kind::ConversAddress, convers_mode_factory(convers, Entry::Address));
    }
    modes
}

#[derive(Clone, Copy)]
enum Entry {
    Node,
    Address,
}

/// Build the conference-mode factory.
///
/// The factory joins the conference for this session and spawns the
/// bridge that gives it what the operator types, telling it they are
/// gone when the mode is dropped.
fn convers_mode_factory(convers: convers_service::Handle, entry: Entry) -> AppModeFactory {
    use session::mode::convers::ConversMode;
    use tokio::sync::mpsc;

    Box::new(move |state| -> AppModeFuture {
        let convers = convers.clone();
        let caller = state.id.clone();
        Box::pin(async move {
            let (said_tx, said_rx) = mpsc::channel(CONVERS_SAID_CHANNEL_CAPACITY);
            let id = match entry {
                Entry::Node => convers.signed_on(said_tx, &caller).await,
                Entry::Address => convers.arrived(said_tx).await,
            }
            .ok_or_else(|| format!("{} is not available.\n", Kind::Convers))?;

            let (typed_tx, mut typed_rx) = mpsc::channel::<Vec<u8>>(CONVERS_TYPED_CHANNEL_CAPACITY);
            tokio::spawn(async move {
                while let Some(line) = typed_rx.recv().await {
                    convers.arrival(id, line).await;
                }
                convers.left(id).await;
            });

            Ok(Box::new(ConversMode::new(said_rx, typed_tx)) as Box<dyn session::mode::Mode>)
        })
    })
}

/// Build the chat-mode factory.
///
/// The factory performs the async chat join for the session's
/// callsign and spawns a bridge task that forwards user input via
/// [`chat_service::Handle::user_input`] and performs
/// [`user_logout`](chat_service::Handle::user_logout) when the input
/// channel closes (the `ChatMode` was dropped).  Returns `Err` when
/// the chat task is gone.
fn chat_mode_factory(
    chat: chat_service::Handle,
    profiles: crate::store::profile::Handle,
) -> AppModeFactory {
    use session::mode::chat::ChatMode;
    use tokio::sync::mpsc;

    Box::new(move |state| -> AppModeFuture {
        let chat = chat.clone();
        let profiles = profiles.clone();
        let id = state.id.clone();
        Box::pin(async move {
            let (chat_tx, chat_rx) = mpsc::channel(CHAT_MESSAGE_CHANNEL_CAPACITY);
            let (name, qth) = name_and_qth(&profiles, &id);
            let (user_id, welcome) = match chat.user_login(id.clone(), name, qth, chat_tx).await {
                Ok(joined) => joined,
                Err(chat_service::ChatError::Refused(why)) => return Err(why),
                Err(chat_service::ChatError::Gone) => {
                    return Err(format!("{} is not available.\n", Kind::Chat));
                }
            };

            let (input_tx, mut input_rx) = mpsc::channel::<String>(CHAT_INPUT_CHANNEL_CAPACITY);
            tokio::spawn(async move {
                while let Some(line) = input_rx.recv().await {
                    let _ = chat.user_input(user_id, line).await;
                }
                chat.user_logout(user_id).await;
            });

            let greeting = (!welcome.is_empty()).then_some(welcome);
            Ok(Box::new(ChatMode::new(chat_rx, input_tx, greeting)) as Box<dyn session::mode::Mode>)
        })
    })
}

fn name_and_qth(
    profiles: &crate::store::profile::Handle,
    id: &crate::types::station::Id,
) -> (String, String) {
    let profile = profiles.get(id.operator()).unwrap_or_else(|e| {
        log::warn!("Chat {id}: reading the caller's profile: {e}");
        None
    });
    let (name, qth) = profile.map(|profile| (profile.name, profile.qth)).unwrap_or_default();
    if name.is_empty() { (id.to_string(), qth) } else { (name, qth) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::session::mock_io::MockIo;
    use crate::apps::session::mode::{Cache, Next};
    use crate::apps::session::{Proven, State};
    use crate::apps::test_helpers::{Double, spawn_station};
    use crate::protocol::transport::Received;
    use crate::types::station;

    fn id(text: &str) -> station::Id {
        station::Id::parse(text).unwrap()
    }

    async fn in_chat(chat: &chat_service::Handle, at: &str) -> bool {
        chat.query_users().await.iter().any(|u| u.id == id("W1AW") && u.node == id(at))
    }

    #[tokio::test]
    async fn a_chat_user_joins_the_links_with_the_name_and_qth_of_their_profile() {
        let (ts, cancel) = spawn_station();
        let (calls_tx, mut calls) = tokio::sync::mpsc::channel(1);
        let chat = chat_service::spawn_chat_task(
            crate::chat::Config {
                enabled: true,
                node_id: id("N7LEM"),
                node_alias: None,
                welcome_msg: String::new(),
                links: vec![crate::chat::engine::LinkCfg { id: id("VK2DOT"), alias: None }],
            },
            std::sync::Arc::new(Double::answering(calls_tx)),
            cancel.clone(),
        );
        let (_, mut far) = calls.recv().await.unwrap();
        assert_eq!(far.recv().await, Ok(Received::Data(bytes::Bytes::from_static(b"*RTL\r"))));
        far.send(bytes::Bytes::from_static(b"OK\r")).await.unwrap();
        let mut profile =
            crate::types::user::Profile::new(id("W1AW").operator(), jiff::Timestamp::UNIX_EPOCH);
        profile.name = "Hiram".to_string();
        profile.qth = "Hartford".to_string();
        ts.profiles.put(profile).unwrap();
        let services = ServiceHandles { chat: Some(chat), ..ServiceHandles::default() };
        let modes = app_modes(
            &ts.station_view(),
            &ts.engine_handles(),
            &ts.store_handles(),
            &services,
            &ts.auth,
        );
        let mut cache = Cache::new();
        let mut state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
        let maker = ts.maker();

        let mut io = MockIo::with_input(vec!["/B"]);
        let mode = cache
            .get_or_create(&Next::Chat, &maker, &modes, &state, Some(Next::Node), io.tty())
            .await;
        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));

        assert_eq!(
            far.recv().await,
            Ok(Received::Data(bytes::Bytes::from_static(b"\x01JN7LEM W1AW Hiram Hartford\r")))
        );
        cancel.cancel();
    }

    #[tokio::test]
    async fn chat_refused_while_the_callsign_is_elsewhere_is_admitted_once_it_leaves() {
        let (ts, cancel) = spawn_station();
        let (calls_tx, mut calls) = tokio::sync::mpsc::channel(1);
        let chat = chat_service::spawn_chat_task(
            crate::chat::Config {
                enabled: true,
                node_id: id("N7LEM"),
                node_alias: None,
                welcome_msg: String::new(),
                links: vec![crate::chat::engine::LinkCfg { id: id("VK2DOT"), alias: None }],
            },
            std::sync::Arc::new(Double::answering(calls_tx)),
            cancel.clone(),
        );
        let (_, mut far) = calls.recv().await.unwrap();
        assert_eq!(far.recv().await, Ok(Received::Data(bytes::Bytes::from_static(b"*RTL\r"))));
        far.send(bytes::Bytes::from_static(b"OK\r\x01JVK2DOT W1AW Hiram CT\r")).await.unwrap();
        while !in_chat(&chat, "VK2DOT").await {
            tokio::task::yield_now().await;
        }
        let mut modes = AppModes::new();
        modes.register(Kind::Chat, chat_mode_factory(chat.clone(), ts.profiles.clone()));
        let mut cache = Cache::new();
        let mut state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
        let maker = ts.maker();

        let mut io = MockIo::new();
        let mode = cache
            .get_or_create(&Next::Chat, &maker, &modes, &state, Some(Next::Node), io.tty())
            .await;
        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
        assert_eq!(io.take_output().await, vec!["*** W1AW is already in chat at VK2DOT.\n"]);

        far.send(bytes::Bytes::from_static(b"\x01LVK2DOT W1AW Hiram CT\r")).await.unwrap();
        while in_chat(&chat, "VK2DOT").await {
            tokio::task::yield_now().await;
        }

        let mut io = MockIo::with_input(vec!["/B"]);
        let mode = cache
            .get_or_create(&Next::Chat, &maker, &modes, &state, Some(Next::Node), io.tty())
            .await;
        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
        assert_eq!(
            io.take_output().await,
            vec!["Hello W1AW, welcome to N7LEM chat\nType /H for help\nUsers:\n  W1AW\n"]
        );
        cancel.cancel();
    }
}
