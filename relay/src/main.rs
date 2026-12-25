// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use tokio::sync::broadcast;

use internet_utils::handler::{Given, Handler};
use internet_utils::serve::Connection;
use internet_utils::services;
use urf::config::RelayConfig;
use urf::packetd::Protocol;
use urf::stationd::lookup::{Lookup, Service};
use urf_relay::Login;

const MONITOR: usize = 1;

struct Station {
    login: Login,
    packet: Protocol,
    forward: messagesd_client::forward::Handle,
}

impl Station {
    async fn found(given: &Given, checks: bool, lookup: &Lookup) -> anyhow::Result<Self> {
        let config = urf::config::load(&given.config)?;
        let login =
            if checks { Login::Checked(services::userd(lookup).await?.auth) } else { Login::Open };
        let messagesd = lookup.find(Service::Messagesd).await.context("cannot find messagesd")?;
        let messagesd = messagesd_client::Client::at(&messagesd)?;
        let partners = config.mail().map(|mail| &*mail.forward_remotes).unwrap_or_default();
        let forward = messagesd.forward(partners);
        Ok(Self { login, packet: packetd(lookup).await, forward })
    }
}

async fn packetd(lookup: &Lookup) -> Protocol {
    match lookup.find(Service::Packetd).await {
        Ok(address) => Protocol::attach(&address, broadcast::channel(MONITOR).0),
        Err(e) => {
            log::info!("cannot find packetd, so the relay places no calls: {e}");
            Protocol::none()
        }
    }
}

async fn converse(
    client: Connection,
    settings: RelayConfig,
    given: Given,
    lookup: Lookup,
) -> anyhow::Result<()> {
    match Station::found(&given, settings.authenticate, &lookup).await {
        Ok(Station { login, packet, forward }) => {
            let fallback = settings.fallback_to_relay;
            urf_relay::serve(client, given.remote, fallback, &login, &packet, Some(&forward))
                .await?;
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
