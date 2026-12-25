// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use internet_utils::handler::Handler;
use urf::stationd::lookup::Service;
use urf_finger::State;
use userd_client::sessions::Sessions;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let handler =
        Handler::started().await.context("finger serves one connection, as stationd starts it")?;
    let userd = handler.station.lookup().find(Service::Userd).await.context("cannot find userd")?;
    let state = State {
        node_id: handler.given.station,
        sessions: Sessions::at(&userd),
        profiles: userd_client::Client::at(&userd)?.profiles,
    };
    let remote = handler.given.remote;
    handler.serve(|opened| urf_finger::serve(opened.into_connection(), remote, &state)).await;
    Ok(())
}
