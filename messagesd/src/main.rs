// SPDX-License-Identifier: ISC

use std::sync::Arc;

use anyhow::Context as _;

use messagesd::calls::program::{LONGEST, Rfmsgsfwd, Settings};
use messagesd::config::Config;
use messagesd::store::Stores;
use messagesd::{Started, Station, USERD_WITHIN};
use stationd_session::programs;
use stationd_session::station_socket::Directory;
use urf::service::Service;
use urf::stationd::lookup::Service as Found;
use urf::stationd::variables;
use urf::time::Clock;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let service = Service::started("messagesd")
        .await
        .context("messagesd is a service that stationd starts")?;
    let config = Config::parse(&service.stanza).context("the messagesd stanza")?;
    let stores = Stores::open(&config.storage, &config.id)
        .with_context(|| format!("cannot open the stores in {}", config.storage.display()))?;
    let lookup = service.station.lookup();
    let userd = lookup.find(Found::Userd).await.context("cannot find userd")?;
    let program = Rfmsgsfwd::new(Settings {
        path: programs::directory()?.join("rfmsgsfwd"),
        station: config.id,
        mail: &config.mail,
        directory: Directory::of([Found::Messagesd, Found::Packetd], &lookup)
            .await
            .context("cannot find what rfmsgsfwd needs")?,
        client: std::env::var(variables::PACKETD_CLIENT).ok(),
        longest: LONGEST,
    });
    let station = Station {
        id: config.id,
        mail: config.mail,
        gateway: config.gateway,
        users: userd_client::Client::at_within(&userd, USERD_WITHIN),
        sessions: userd_client::sessions::Sessions::at(&userd),
        clock: Clock::system(),
        program: Arc::new(program),
    };
    let Started { router, programs } =
        messagesd::start(stores, station).context("cannot start the forward task")?;
    log::info!("messagesd is up; its stores are in {}", config.storage.display());
    service.serve_and_finish(router, programs.end()).await?;
    Ok(())
}
