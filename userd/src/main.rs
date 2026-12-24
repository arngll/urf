// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use urf::service::Service;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let service =
        Service::started("userd").await.context("userd is a service that stationd starts")?;
    log::info!("userd is up");
    service.serve(userd::router()).await?;
    Ok(())
}
