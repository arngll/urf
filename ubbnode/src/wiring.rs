// SPDX-License-Identifier: ISC

//! Builds the registry of application modes from the node's stores and
//! services.

use crate::{bbs, node, session};
use urf::auth;
use urf::store::Stores;

use session::mode::{
    AppModeFactory, AppModeFuture, AppModes, Handles, Kind, ServiceHandles, StationView,
    unavailable,
};

// Design: [maker-decomposition](/docs/Archive/maker-decomposition.md)

/// Build the application mode registry.
///
/// Node is always registered.  The BBS is registered when it is configured
/// and the forward task is running, and chat and CONVERS when each is
/// configured and the conferences are available.
pub fn app_modes(
    station: &StationView,
    handles: &Handles,
    stores: &Stores,
    messagesd: &messagesd_client::Client,
    services: &ServiceHandles,
    auth: &auth::AuthService,
) -> AppModes {
    let mut modes = AppModes::new();
    modes.register(
        Kind::Node,
        node::mode::factory(station, handles, stores, messagesd, services, auth),
    );
    match services.bbs() {
        Some((forward, config)) => {
            modes.register(
                Kind::Bbs,
                bbs::mode::factory(stores, messagesd, forward, config, auth.clone()),
            );
        }
        None if services.bbs_config.is_some() => {
            log::error!(
                "the BBS is configured but the forward task is not running, so it is not offered: \
                 a BBS that cannot route what it is given would swallow mail"
            );
        }
        None => {}
    }
    if let Some(conferences) = services.chat(&station.config) {
        modes
            .register(Kind::Chat, chat_mode_factory(conferences, station, stores.profiles.clone()));
    }
    if let Some(conferences) = services.convers(&station.config) {
        modes.register(
            Kind::Convers,
            convers_mode_factory(conferences.clone(), station, Entry::Node),
        );
        modes.register(
            Kind::ConversAddress,
            convers_mode_factory(conferences, station, Entry::Address),
        );
    }
    modes
}

use session::mode::convers::Entry;

fn convers_mode_factory(
    conferences: chatd_client::conference::Conferences,
    station: &StationView,
    entry: Entry,
) -> AppModeFactory {
    use session::mode::convers::{Conference, ConversMode};

    let config = station.config.clone();
    Box::new(move |state| -> AppModeFuture {
        let conferences = conferences.clone();
        let caller = state.id;
        let conference = Conference::of(&config);
        Box::pin(async move {
            let conference =
                conference.ok_or_else(|| format!("{} is not available.\n", Kind::Convers))?;
            let mode = ConversMode::join(conferences, caller, conference, entry)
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
    conferences: chatd_client::conference::Conferences,
    station: &StationView,
    profiles: urf::store::profile::Handle,
) -> AppModeFactory {
    use session::mode::chat::{ChatMode, Joining};

    let config = station.config.clone();
    Box::new(move |state| -> AppModeFuture {
        let conferences = conferences.clone();
        let profiles = profiles.clone();
        let id = state.id;
        let greeting = greeting(&config, &id);
        Box::pin(async move {
            let (name, qth) = name_and_qth(&profiles, &id);
            let attributes =
                chatd_client::conference::Attributes { name, qth, personal: String::new() };
            let mode = ChatMode::join(conferences, Joining { caller: id, attributes, greeting })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Proven;
    use crate::session::State;
    use crate::session::mock_io::MockIo;
    use crate::session::mode::Cache;
    use crate::session::mode::Next;
    use crate::test_util::spawn_station_with_config;
    use chatd_client::conference::{Attributes, Topic};
    use chatd_client::test_util::Asked;
    use urf::types::station;

    fn id(text: &str) -> station::Id {
        station::Id::parse(text).unwrap()
    }

    #[tokio::test]
    async fn a_chat_user_joins_chat_with_the_name_and_qth_of_their_profile() {
        let mut config = urf::test_util::test_config();
        config.services.get_or_insert_with(Default::default).chat =
            Some(urf::config::ChatConfig::default());
        let (ts, _cancel) = spawn_station_with_config(config);
        let mut profile =
            urf::types::user::Profile::new(id("W1AW").operator(), jiff::Timestamp::UNIX_EPOCH);
        profile.name = "Hiram".to_string();
        profile.qth = "Hartford".to_string();
        ts.stores.profiles.put(profile).unwrap();
        let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
        let services =
            ServiceHandles { conferences: Some(conferences), ..ServiceHandles::default() };
        let modes = app_modes(
            &ts.station_view(),
            &ts.handles(),
            &ts.store_handles(),
            &ts.messagesd,
            &services,
            &ts.auth,
        );
        let mut cache = Cache::new();
        let state = State::new(id("W1AW"), Proven::Nothing, id("N7LEM"));
        let mut io = MockIo::new();
        cache.get_or_create(&Next::Chat, &ts.maker(), &modes, &state, io.tty()).await;
        assert_eq!(
            fake.asked.recv().await,
            Some(Asked::Join {
                topic: Topic::Chat(chatd_client::chat::Topic::default()),
                attributes: Attributes {
                    name: "Hiram".into(),
                    qth: "Hartford".into(),
                    personal: String::new()
                },
            })
        );
    }
}
