// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use internet_utils::handler::{Given, Handler};
use internet_utils::serve::Connection;
use internet_utils::services;
use urf::stationd::lookup::Lookup;
use urf_imap::server;

async fn converse(client: Connection, given: Given, lookup: Lookup) -> anyhow::Result<()> {
    match tokio::try_join!(services::userd(&lookup), services::messagesd(&lookup)) {
        Ok((users, messagesd)) => {
            server::serve(client, &users.auth, &given.station, &messagesd.messages).await?;
        }
        Err(why) => {
            log::error!("IMAP {}: turned away: {:#}", given.remote, anyhow::Error::from(why));
            services::turn_away(client, server::UNAVAILABLE).await?;
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let handler =
        Handler::started().await.context("imap serves one connection, as stationd starts it")?;
    let given = handler.given.clone();
    let lookup = handler.station.lookup();
    handler.serve(|opened| converse(opened.into_connection(), given, lookup)).await;
    Ok(())
}
