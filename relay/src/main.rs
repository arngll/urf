// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use tokio::sync::broadcast;

use internet_utils::handler::{Given, Handler};
use internet_utils::serve::Connection;
use internet_utils::services;
use urf::packetd::Protocol;
use urf::stationd::lookup::{Lookup, Service};
use urf_config::RelayConfig;
use userd_client::auth::AuthService;

const MONITOR: usize = 1;

struct Station {
    auth: AuthService,
    packet: Protocol,
    bbs: Option<messagesd_client::forward::Handle>,
}

impl Station {
    async fn found(given: &Given, lookup: &Lookup) -> anyhow::Result<Self> {
        let config = urf_config::load(&given.config)?;
        let auth = services::userd(lookup).await?.auth;
        let messagesd = lookup.find(Service::Messagesd).await.context("cannot find messagesd")?;
        let messagesd = messagesd_client::Client::at(&messagesd);
        let bbs = config.mail().map(|mail| messagesd.forward(&mail.forward_remotes));
        Ok(Self { auth, packet: packetd(lookup).await, bbs })
    }
}

async fn packetd(lookup: &Lookup) -> Protocol {
    let (monitor, _) = broadcast::channel(MONITOR);
    Protocol::found_by(lookup, monitor).await.unwrap_or_else(|e| {
        log::info!("cannot find packetd, so the relay places no calls: {e}");
        Protocol::none()
    })
}

async fn converse(
    client: Connection,
    settings: RelayConfig,
    given: Given,
    lookup: Lookup,
) -> anyhow::Result<()> {
    match Station::found(&given, &lookup).await {
        Ok(Station { auth, packet, bbs }) => {
            let fallback = settings.fallback_to_relay;
            urf_relay::serve(client, given.remote, fallback, &auth, &packet, bbs.as_ref()).await?;
        }
        Err(why) => log::error!("Relay {}: hanging up: {why:#}", given.remote),
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let handler =
        Handler::started().await.context("relay serves one connection, as stationd starts it")?;
    let settings =
        RelayConfig::parse(&handler.settings)?.context("the relay block has no address")?;
    let given = handler.given.clone();
    let lookup = handler.station.lookup();
    handler.serve(|opened| converse(opened.into_connection(), settings, given, lookup)).await;
    Ok(())
}
