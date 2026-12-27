// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use internet_utils::handler::{Given, Handler};
use internet_utils::serve::Connection;
use internet_utils::services::{self, Mail};
use urf::stationd::lookup::Lookup;

async fn converse(client: Connection, given: Given, lookup: Lookup) -> anyhow::Result<()> {
    match services::mail(&given, &lookup).await {
        Ok(Mail { home, users, messages }) => {
            urf_pop3::serve(client, &users.auth, &home, &messages).await?;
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
