// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use tokio::sync::broadcast;

use internet_utils::handler::{Given, Handler, Opened};
use internet_utils::services;
use urf::packetd::Protocol;
use urf::stationd::lookup::{Lookup, Service};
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
        let bbs = config.mail().map(|_| messagesd.forward());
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

async fn converse(opened: Opened, given: Given, lookup: Lookup) -> anyhow::Result<()> {
    let (client, hung_up) = opened.into_watched()?;
    match Station::found(&given, &lookup).await {
        Ok(Station { auth, packet, bbs }) => {
            urf_relay::serve(client, hung_up, given.remote, &auth, &packet, bbs.as_ref()).await?;
        }
        Err(why) => log::error!("Relay {}: hanging up: {why:#}", given.remote),
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let handler =
        Handler::started().await.context("relay serves one connection, as stationd starts it")?;
    let given = handler.given.clone();
    let lookup = handler.station.lookup();
    handler.serve(|opened| converse(opened, given, lookup)).await;
    Ok(())
}
