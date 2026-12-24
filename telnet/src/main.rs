// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use internet_utils::answering::Answering;
use internet_utils::handler::Handler;
use urf::config::listener;
use urf_telnet::server;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let handler =
        Handler::started().await.context("telnet serves one connection, as stationd starts it")?;
    let settings = listener::Telnet::parse(&handler.settings)?;
    let given = handler.given.clone();
    let stop = handler.stop.clone();
    let answering = Answering::found(&given, &handler.station.lookup(), stop.clone()).await?;
    handler
        .serve_until_stopped(|opened| async move {
            server::serve(opened.into_connection(), &given, &settings, &answering, &stop).await
        })
        .await;
    Ok(())
}
