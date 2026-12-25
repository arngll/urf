// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use internet_utils::handler::Handler;
use stationd_session::answering::Answering;
use urf_config::listener;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let handler =
        Handler::started().await.context("ssh serves one connection, as stationd starts it")?;
    let listener::Ssh { host_key, serves } = listener::Ssh::parse(&handler.settings)?;
    let key = russh::keys::load_secret_key(&host_key, None)
        .with_context(|| format!("cannot load the host key {}", host_key.display()))?;
    let given = handler.given.clone();
    let stop = handler.stop.clone();
    let lookup = handler.station.lookup();
    let answering = Answering::found(&given.config, given.remote, &lookup, stop.clone()).await?;
    handler
        .serve_until_stopped(|opened| {
            urf_ssh::serve(opened.into_connection(), key, given, serves, answering, stop)
        })
        .await;
    Ok(())
}
