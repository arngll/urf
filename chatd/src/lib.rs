// SPDX-License-Identifier: ISC

mod backlog;
pub mod chat;
pub mod config;
pub mod convers;
pub mod hub;
mod interface;
pub mod links;
#[cfg(any(test, feature = "test-util"))]
pub mod test_util;

use std::sync::Arc;

use chat_api::v1::conferences_server::ConferencesServer;
use chatd_client::conference::Conference;
use tokio_util::sync::CancellationToken;
use tonic::transport::Server;
use tonic::transport::server::Router;
use urf::circuit::Circuit;
use urf::packetd::Protocol;
use urf::types::station;
use urf::types::time::Clock;

use crate::config::Config;

#[derive(Clone)]
pub struct Conferences {
    chat: Option<chat::Handle>,
    convers: Option<convers::Handle>,
    endpoint: String,
}

impl Conferences {
    pub fn start(
        config: &Config,
        packetd: Option<&Arc<Protocol>>,
        clock: &Clock,
        cancel: &CancellationToken,
    ) -> Result<Self, zmq::Error> {
        let publisher = hub::Publisher::bind(&format!("ipc://{}", config.publisher.display()))?;
        let chat = chat::Config::of(config).map(|chat| {
            chat::spawn(chat, packetd, publisher.clone(), clock.clone(), cancel.child_token())
        });
        let convers = config.convers.as_ref().map(|convers| {
            convers::spawn(
                convers,
                &config.id,
                packetd,
                publisher.clone(),
                clock.clone(),
                cancel.child_token(),
            )
        });
        Ok(Self { chat, convers, endpoint: publisher.endpoint().to_owned() })
    }

    fn has(&self, conference: Conference) -> bool {
        self.service(conference).is_some()
    }

    fn service(&self, conference: Conference) -> Option<&hub::Service> {
        match conference {
            Conference::Chat => self.chat.as_ref().map(chat::Handle::service),
            Conference::Convers => self.convers.as_ref().map(convers::Handle::service),
        }
    }

    async fn answers(&self, conference: Conference, caller: &station::Id) -> bool {
        match (conference, &self.chat, &self.convers) {
            (Conference::Chat, Some(chat), _) => chat.answers(caller).await,
            (Conference::Convers, _, Some(convers)) => convers.answers(caller),
            _ => false,
        }
    }

    async fn answer(
        &self,
        conference: Conference,
        caller: &station::Id,
        circuit: Circuit,
    ) -> Result<(), Circuit> {
        match (conference, &self.chat, &self.convers) {
            (Conference::Chat, Some(chat), _) => chat.answer(caller, circuit).await,
            (Conference::Convers, _, Some(convers)) => convers.answer(caller, circuit).await,
            _ => Err(circuit),
        }
    }
}

pub fn router(conferences: Conferences) -> Router {
    Server::builder().add_service(ConferencesServer::new(conferences))
}
