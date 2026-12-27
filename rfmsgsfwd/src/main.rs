// SPDX-License-Identifier: ISC

use std::sync::Arc;

use anyhow::Context as _;
use tokio_util::sync::CancellationToken;

use rfmsgsfwd::Forward;
use rfmsgsfwd::given::Given;
use urf::packetd::Protocol;
use urf::shutdown::Signals;
use urf::stationd::Socket;
use urf::stationd::lookup::Service;
use urf::telemetry::TelemetryConfig;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let given = Given::read(std::env::args().skip(1), |name| std::env::var(name).ok())
        .context("rfmsgsfwd forwards to one partner, as messagesd starts it")?;
    let _telemetry = urf::telemetry::init_to_stderr("rfmsgsfwd", &TelemetryConfig::default())?;
    let stopping = stopping().context("installing the signal handlers")?;
    let Given { station, client, partner } = given;
    let lookup = Socket::inherited().await.context("cannot reach messagesd")?.lookup();
    let messagesd = lookup.find(Service::Messagesd).await.context("cannot find messagesd")?;
    let messages = messagesd_client::Client::at(&messagesd).forward();
    let packet = if let Some(client) = client {
        let packetd = lookup.find(Service::Packetd).await.context("cannot find packetd")?;
        Protocol::acting_for(&packetd, client).await
    } else {
        log::warn!("the station is not registered with packetd");
        Protocol::none()
    };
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

fn stopping() -> std::io::Result<CancellationToken> {
    let signals = Signals::register()?;
    let stopping = CancellationToken::new();
    let asked = stopping.clone();
    tokio::spawn(async move {
        signals.received().await;
        asked.cancel();
    });
    Ok(stopping)
}
