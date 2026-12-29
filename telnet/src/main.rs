// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use internet_utils::handler::{Handler, Opened};
use stationd_session::answering::Answering;
use urf_config::listener;
use urf_telnet::codec::TelnetStream;
use urf_telnet::server;
use urf_telnet::urgent::Typed;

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
            let typed = match &opened {
                Opened::Plain { stream, upgrade: _ } => Some(Typed::on(stream)?),
                Opened::Secured(_) => None,
            };
            let (connection, hung_up) = opened.into_watched()?;
            let telnet = TelnetStream::new(connection, typed);
            server::serve(telnet, hung_up, &given, &settings, &answering, &stop).await
        })
        .await;
    Ok(())
}
