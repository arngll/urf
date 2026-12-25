// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use internet_utils::handler::{Given, Handler};
use internet_utils::serve::Connection;
use internet_utils::services;
use urf::stationd::lookup::Lookup;

async fn converse(client: Connection, given: Given, lookup: Lookup) -> anyhow::Result<()> {
    match tokio::try_join!(services::userd(&lookup), services::messagesd(&lookup)) {
        Ok((users, messagesd)) => {
            urf_pop3::serve(client, &users.auth, &given.station, &messagesd.messages).await?;
        }
        Err(why) => {
            log::error!("POP3 {}: turned away: {:#}", given.remote, anyhow::Error::from(why));
            services::turn_away(client, urf_pop3::UNAVAILABLE).await?;
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let handler =
        Handler::started().await.context("pop3 serves one connection, as stationd starts it")?;
    let given = handler.given.clone();
    let lookup = handler.station.lookup();
    handler.serve(|opened| converse(opened.into_connection(), given, lookup)).await;
    Ok(())
}
