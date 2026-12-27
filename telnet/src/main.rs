// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use internet_utils::handler::Handler;
use stationd_session::answering::Answering;
use urf_config::listener;
use urf_telnet::server;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let handler =
        Handler::started().await.context("telnet serves one connection, as stationd starts it")?;
    let settings = listener::Telnet::parse(&handler.settings)?;
    let given = handler.given.clone();
    let stop = handler.stop.clone();
    let lookup = handler.station.lookup();
    let answering = Answering::found(&given.config, given.remote, &lookup, stop.clone()).await?;
    handler
        .serve_until_stopped(|opened| async move {
            let watch = opened.watched()?;
            let hung_up = async move { watch.hung_up().await };
            let connection = opened.into_connection();
            server::serve(connection, hung_up, &given, &settings, &answering, &stop).await
        })
        .await;
    Ok(())
}
