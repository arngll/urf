// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use internet_utils::handler::{Given, Handler};
use internet_utils::serve::Connection;
use internet_utils::services::{self, Mail};
use urf::stationd::lookup::Lookup;
use urf_imap::server;

async fn converse(client: Connection, given: Given, lookup: Lookup) -> anyhow::Result<()> {
    match services::mail(&given, &lookup).await {
        Ok(Mail { home, users, messages }) => {
            server::serve(client, &users.auth, &home, &messages).await?;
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
