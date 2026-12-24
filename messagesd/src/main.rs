// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use messagesd::config::Config;
use messagesd::store::Stores;
use urf::service::Service;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let service = Service::started("messagesd")
        .await
        .context("messagesd is a service that stationd starts")?;
    let config = Config::parse(&service.stanza).context("the messagesd stanza")?;
    let stores = Stores::open(&config.storage, &config.id)
        .with_context(|| format!("cannot open the stores in {}", config.storage.display()))?;
    log::info!("messagesd is up; its stores are in {}", config.storage.display());
    service.serve(messagesd::router(stores)).await?;
    Ok(())
}
