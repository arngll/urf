// SPDX-License-Identifier: ISC

use std::sync::Arc;

use anyhow::Context as _;
use tokio_util::sync::CancellationToken;

use rfmsgsfwd::Forward;
use rfmsgsfwd::given::Given;
use urf::packetd::Protocol;
use urf::service::Until;
use urf::shutdown::Signals;
use urf::stationd::lookup::Service;
use urf::telemetry::TelemetryConfig;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let given = Given::read(std::env::args().skip(1), |name| std::env::var(name).ok())
        .context("rfmsgsfwd forwards to one partner, as messagesd starts it")?;
    let _telemetry = urf::telemetry::init_to_stderr("rfmsgsfwd", &TelemetryConfig::default())?;
    let signals = Signals::register().context("installing the signal handlers")?;
    let until = Until::attached(signals).await.context("cannot reach messagesd")?;
    let lookup = until.station.lookup();
    let stopping = stopping(until);
    let Given { station, client, partner } = given;
    let messagesd = lookup.find(Service::Messagesd).await.context("cannot find messagesd")?;
    let messages = messagesd_client::Client::at(&messagesd).forward();
    let packetd = lookup.find(Service::Packetd).await.context("cannot find packetd")?;
    let packet = Protocol::acting_for(&packetd, client).await;
    let forward = Forward {
        station,
        partner: Arc::new(partner),
        packet: Arc::new(packet),
        messages,
        now: jiff::Timestamp::now(),
        rng: rand::make_rng(),
    };
    Ok(forward.run(stopping).await?)
}

fn stopping(mut until: Until) -> CancellationToken {
    let stopping = CancellationToken::new();
    let asked = stopping.clone();
    tokio::spawn(async move {
        until.told_to_stop().await;
        asked.cancel();
    });
    stopping
}
