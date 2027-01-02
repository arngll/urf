// SPDX-License-Identifier: ISC

use std::sync::Arc;

use anyhow::Context as _;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use chatd::Conferences;
use chatd::config::Config;
use urf::packetd::Protocol;
use urf::service::Service;
use urf::time::Clock;

const MONITOR: usize = 16;

async fn packetd(station: &urf::stationd::Socket) -> Option<Arc<Protocol>> {
    let (monitor, _) = broadcast::channel(MONITOR);
    match Protocol::found_by(&station.lookup(), monitor).await {
        Ok(protocol) => Some(Arc::new(protocol)),
        Err(e) => {
            log::warn!("cannot find packetd, so the conferences are not linked: {e}");
            None
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let service =
        Service::started("chatd").await.context("chatd is a service that stationd starts")?;
    let config = Config::parse(&service.stanza).context("the chatd stanza")?;
    let passed = service.passed()?;
    let packetd = packetd(&service.station).await;
    let never = CancellationToken::new();
    let conferences = Conferences::start(&config, packetd.as_ref(), &Clock::system(), &never)
        .await
        .with_context(|| format!("cannot publish at {}", config.publisher.display()))?;
    tokio::spawn(chatd::links::answer(conferences.clone(), passed));
    log::info!("chatd is up; it publishes at {}", config.publisher.display());
    service.serve(chatd::router(conferences)).await?;
    Ok(())
}
