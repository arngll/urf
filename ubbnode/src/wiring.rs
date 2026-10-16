// SPDX-License-Identifier: ISC

//! How the node's sessions are wired to its stores and services: the
//! store and service handles a session mode is given, and the
//! registry of application modes built from them.

use crate::{bbs, node, session};
use urf::auth;
use urf::store::Stores;

use session::mode::{AppModeFactory, AppModeFuture, AppModes, EngineHandles, Kind, StationView};

// ── Application sub-structs ──────────────────────────────────────
//
// Design: [maker-decomposition](/docs/ubbnode/design/maker-decomposition.md)

// ── Application mode registry assembly ───────────────────────────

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
    stores: &Stores,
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
    if let Some(bus) = services.chat(&station.config) {
        modes.register(Kind::Chat, chat_mode_factory(bus, station, stores.profiles.clone()));
    }
    if let Some(bus) = services.convers(&station.config) {
        modes.register(Kind::Convers, convers_mode_factory(bus.clone(), station, Entry::Node));
        modes.register(Kind::ConversAddress, convers_mode_factory(bus, station, Entry::Address));
    }
    modes
}

use session::mode::convers::Entry;

fn unavailable(kind: Kind) -> impl FnOnce(urf::station::Error) -> String {
    move |e| {
        log::warn!("{kind}: {e}");
        format!("{kind} is not available.\n")
    }
}

fn convers_mode_factory(
    bus: urf::station::bus::Bus,
    station: &StationView,
    entry: Entry,
) -> AppModeFactory {
    use session::mode::convers::{Conference, ConversMode};

    let config = station.config.clone();
    Box::new(move |state| -> AppModeFuture {
        let bus = bus.clone();
        let caller = state.id;
        let conference = Conference::of(&config);
        Box::pin(async move {
            let conference =
                conference.ok_or_else(|| format!("{} is not available.\n", Kind::Convers))?;
            let mode = ConversMode::join(bus, caller, conference, entry)
                .await
                .map_err(unavailable(Kind::Convers))?;
            Ok(Box::new(mode) as Box<dyn session::mode::Mode>)
        })
    })
}

fn greeting(config: &urf::config::Config, id: &urf::types::station::Id) -> String {
    let chat = config.services.as_ref().and_then(|s| s.chat.as_ref());
    let node = chat
        .into_iter()
        .flat_map(|c| c.address.iter())
        .find_map(|a| match a {
            urf::config::services::Address::Ax25 { id, .. } => Some(*id),
            _ => None,
        })
        .unwrap_or(config.station.id);
    let mut out = String::new();
    if let Some(welcome) = chat.map(|c| c.welcome.as_str()).filter(|w| !w.is_empty()) {
        out.push_str(welcome);
        out.push('\n');
    }
    out.push_str(&format!("Hello {id}, welcome to {node} chat\nType /H for help\n"));
    out
}

fn chat_mode_factory(
    bus: urf::station::bus::Bus,
    station: &StationView,
    profiles: urf::store::profile::Handle,
) -> AppModeFactory {
    use session::mode::chat::{ChatMode, Joining};

    let config = station.config.clone();
    Box::new(move |state| -> AppModeFuture {
        let bus = bus.clone();
        let profiles = profiles.clone();
        let id = state.id;
        let greeting = greeting(&config, &id);
        Box::pin(async move {
            let (name, qth) = name_and_qth(&profiles, &id);
            let attributes = urf::station::bus::Attributes { name, qth, personal: String::new() };
            let mode = ChatMode::join(bus, Joining { caller: id, attributes, greeting })
                .await
                .map_err(unavailable(Kind::Chat))?;
            Ok(Box::new(mode) as Box<dyn session::mode::Mode>)
        })
    })
}

fn name_and_qth(
    profiles: &urf::store::profile::Handle,
    id: &urf::types::station::Id,
) -> (String, String) {
    let profile = profiles.get(id.operator()).unwrap_or_else(|e| {
        log::warn!("Chat {id}: reading the caller's profile: {e}");
        None
    });
    let (name, qth) = profile.map(|profile| (profile.name, profile.qth)).unwrap_or_default();
    if name.is_empty() { (id.to_string(), qth) } else { (name, qth) }
}

/// Optional service handles — present when the service is configured.
#[derive(Clone, Default)]
pub struct ServiceHandles {
    pub forward: Option<urf::mail::forward::Handle>,
    pub bus: Option<urf::station::bus::Bus>,
    pub aprs: Option<urf::aprs::client::Client>,
    pub bbs_config: Option<urf::mail::BbsConfig>,
}

impl ServiceHandles {
    /// The forward task and the BBS configuration, when both are there:
    /// a BBS that cannot route what it is given would swallow mail.
    pub(crate) fn bbs(&self) -> Option<(urf::mail::forward::Handle, urf::mail::BbsConfig)> {
        self.forward.clone().zip(self.bbs_config.clone())
    }

    pub(crate) fn chat(&self, config: &urf::config::Config) -> Option<urf::station::bus::Bus> {
        config.services.as_ref()?.chat.as_ref()?;
        self.bus.clone()
    }

    pub(crate) fn convers(&self, config: &urf::config::Config) -> Option<urf::station::bus::Bus> {
        config.services.as_ref()?.convers.as_ref()?;
        self.bus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Proven;
    use crate::session::State;
    use crate::session::mock_io::MockIo;
    use crate::session::mode::Cache;
    use crate::session::mode::Next;
    use crate::test_helpers::spawn_station_with_config;
    use urf::station::bus::{Attributes, Topic, Up};
    use urf::types::station;

    fn id(text: &str) -> station::Id {
        station::Id::parse(text).unwrap()
    }

    #[tokio::test]
    async fn a_chat_user_joins_the_bus_with_the_name_and_qth_of_their_profile() {
        let mut config = urf::test_util::test_config();
        config.services.get_or_insert_with(Default::default).chat =
            Some(urf::config::ChatConfig::default());
        let (ts, _cancel) = spawn_station_with_config(config);
        let mut profile =
            urf::types::user::Profile::new(id("W1AW").operator(), jiff::Timestamp::UNIX_EPOCH);
        profile.name = "Hiram".to_string();
        profile.qth = "Hartford".to_string();
        ts.profiles.put(profile).unwrap();
        let (bus, mut fake) = urf::test_util::fake_bus().await;
        let services = ServiceHandles { bus: Some(bus), ..ServiceHandles::default() };
        let modes = app_modes(
            &ts.station_view(),
            &ts.engine_handles(),
            &ts.store_handles(),
            &services,
            &ts.auth,
        );
        let mut cache = Cache::new();
        let state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
        let mut io = MockIo::new();
        cache.get_or_create(&Next::Chat, &ts.maker(), &modes, &state, io.tty()).await;
        assert_eq!(
            fake.heard.recv().await,
            Some(Up::Join {
                topic: Topic::Chat(urf::chat::message::Topic::default()),
                attributes: Attributes {
                    name: "Hiram".into(),
                    qth: "Hartford".into(),
                    personal: String::new()
                },
            })
        );
    }
}
