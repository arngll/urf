// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use internet_utils::handler::{Given, Handler};
use internet_utils::serve::Connection;
use internet_utils::services;
use urf::stationd::lookup::Lookup;

struct Station {
    users: userd_client::Client,
    forward: messagesd_client::forward::Handle,
    isp_gateway: bool,
}

impl Station {
    async fn found(given: &Given, lookup: &Lookup) -> anyhow::Result<Self> {
        let config = urf::config::load(&given.config)?;
        let (users, messagesd) =
            tokio::try_join!(services::userd(lookup), services::messagesd(lookup))?;
        Ok(Self { users, forward: messagesd.forward(&[]), isp_gateway: config.isp.is_some() })
    }
}

async fn converse(client: Connection, given: Given, lookup: Lookup) -> anyhow::Result<()> {
    match Station::found(&given, &lookup).await {
        Ok(Station { users, forward, isp_gateway }) => {
            urf_smtp::serve(client, &users.auth, &given.station, Some(&forward), isp_gateway)
                .await?;
        }
        Err(why) => {
            log::error!("SMTP {}: turned away: {why:#}", given.remote);
            services::turn_away(client, &urf_smtp::unavailable(&given.station)).await?;
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let handler =
        Handler::started().await.context("smtp serves one connection, as stationd starts it")?;
    let given = handler.given.clone();
    let lookup = handler.station.lookup();
    handler.serve(|opened| converse(opened.into_connection(), given, lookup)).await;
    Ok(())
}
