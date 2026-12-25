// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use messagesd::config::Config;
use messagesd::store::Stores;
use messagesd::{Station, USERD_WITHIN};
use urf::service::Service;
use urf::stationd::lookup::Service as Found;
use urf::time::Clock;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let service = Service::started("messagesd")
        .await
        .context("messagesd is a service that stationd starts")?;
    let config = Config::parse(&service.stanza).context("the messagesd stanza")?;
    let stores = Stores::open(&config.storage, &config.id)
        .with_context(|| format!("cannot open the stores in {}", config.storage.display()))?;
    let userd = service.station.lookup().find(Found::Userd).await.context("cannot find userd")?;
    let station = Station {
        id: config.id,
        mail: config.mail,
        packet_logs: config.packet_logs,
        isp_gateway: config.isp_gateway,
        users: userd_client::Client::at_within(&userd, USERD_WITHIN),
        sessions: userd_client::sessions::Sessions::at(&userd),
        clock: Clock::system(),
    };
    let router = messagesd::router(stores, station).context("cannot start the forward task")?;
    log::info!("messagesd is up; its stores are in {}", config.storage.display());
    service.serve(router).await?;
    Ok(())
}
