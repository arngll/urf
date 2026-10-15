// SPDX-License-Identifier: ISC

//! aprsd — APRS on packetd's session interface: an IGate,
//! beacons and messaging, serving what it hears to ubbnode.

#[cfg(test)]
mod fake_packetd;
mod gps_feed;
mod handle;
mod heard;
mod is_client;
mod serve;
mod task;

use anyhow::Context;
use aprsd::config::{AprsConfig, AprsWeather, Daemon};
use aprsd::engine::Engine;
use packet_api::packet_client::PacketClient;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use weather_api::weather_client::WeatherClient;

#[derive(clap::Parser)]
#[command(name = "aprsd")]
struct Args {
    config: std::path::PathBuf,
    #[arg(long, help = "Check the configuration, say what would run, and exit")]
    check: bool,
}

fn read(path: &std::path::Path) -> anyhow::Result<Daemon> {
    let shown = path.display();
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {shown}"))?;
    Daemon::parse(&text).with_context(|| format!("parsing {shown}"))
}

fn main() -> anyhow::Result<()> {
    let args = <Args as clap::Parser>::parse();
    let config = read(&args.config)?;
    if args.check {
        println!("{}", config.summary().join("\n"));
        return Ok(());
    }

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let _telemetry =
            urf::telemetry::init("aprsd", &urf::telemetry::TelemetryConfig::default())?;
        run(config).await
    })
}

async fn offered_ports(
    sessions: &mut PacketClient<tonic::transport::Channel>,
    mut backoff: urf::retry::Backoff,
) -> Vec<String> {
    loop {
        match sessions.ports(packet_api::PortsRequest {}).await {
            Ok(reply) => return reply.into_inner().ports.into_iter().map(|p| p.name).collect(),
            Err(status) => tracing::warn!("the engine is out of reach: {}", status.message()),
        }
        tokio::time::sleep(backoff.wait()).await;
    }
}

fn forget_killed(aprs: &mut AprsConfig) -> anyhow::Result<()> {
    if let Some(path) = &aprs.killed_objects {
        let killed = aprsd::killed::load(path)
            .with_context(|| format!("reading killed objects from {}", path.display()))?;
        aprs.objects.retain(|object| !killed.contains(object.name.as_str()));
    }
    Ok(())
}

type Uplink = (is_client::IsClientConfig, (mpsc::Sender<String>, mpsc::Receiver<String>));

fn uplink(aprs: &AprsConfig) -> Option<Uplink> {
    aprs.igate.as_ref().map(|igate| {
        (
            is_client::IsClientConfig {
                host: igate.host.clone(),
                port: igate.port,
                id: aprs.id.clone(),
                passcode: igate.passcode,
                filter: igate.filter.clone(),
            },
            mpsc::channel(64),
        )
    })
}

fn weather_client(
    weather: Option<&AprsWeather>,
) -> anyhow::Result<Option<WeatherClient<tonic::transport::Channel>>> {
    weather
        .map(|weather| {
            let channel = urf::dial::dial_lazy(&weather.address)
                .with_context(|| format!("reaching the weather server at {}", weather.address))?;
            Ok(WeatherClient::new(channel))
        })
        .transpose()
}

async fn run(mut config: Daemon) -> anyhow::Result<()> {
    let channel = urf::dial::dial_lazy(&config.engine)
        .with_context(|| format!("reaching the engine at {}", config.engine))?;
    let mut sessions = PacketClient::new(channel);
    let offered = offered_ports(
        &mut sessions,
        urf::retry::Backoff::doubling(heard::FIRST_RETRY, heard::LONGEST_RETRY),
    )
    .await;
    forget_killed(&mut config.aprs)?;
    let engine = Engine::for_service(&config.aprs, &offered);
    tracing::info!(
        "APRS as {} on ports {:?} through {}",
        config.aprs.id,
        engine.config().ports,
        config.engine
    );

    let cancel = CancellationToken::new();
    let uplink = uplink(&config.aprs);
    let weather = weather_client(config.aprs.weather.as_ref())?;
    let handle = task::spawn(
        engine,
        sessions,
        uplink.as_ref().map(|(_, (tx, _))| tx.clone()),
        weather,
        config.aprs.killed_objects.clone(),
        cancel.child_token(),
    );
    if let Some(gps) = &config.aprs.gps {
        tracing::info!("GPS: following {}:{}", gps.host, gps.port);
        gps_feed::spawn(gps.host.clone(), gps.port, handle.clone(), cancel.child_token());
    }
    if let Some((cfg, (_, rx))) = uplink {
        tracing::info!("APRS-IS: client connecting to {}:{}", cfg.host, cfg.port);
        is_client::spawn_is_client(cfg, handle.is_lines(), rx, cancel.child_token());
    }

    let listener = tokio::net::TcpListener::bind(config.serve)
        .await
        .with_context(|| format!("binding {} for ubbnode", config.serve))?;
    let at = listener.local_addr().unwrap_or(config.serve);
    tracing::info!("aprsd is serving ubbnode on {at}");
    let serving = tonic::transport::Server::builder()
        .add_service(serve::Service::server(handle))
        .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener));

    let signals = urf::shutdown::Signals::register().context("installing the signal handlers")?;
    tokio::select! {
        result = serving => result.context("serving ubbnode")?,
        () = signals.received() => {}
    }
    tracing::info!("shutdown signal received");
    cancel.cancel();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use packet_api::packet_client::PacketClient;

    use crate::fake_packetd::{Engine, serve};

    #[tokio::test]
    async fn the_ports_of_an_engine_not_there_at_first_are_asked_for_once_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("packetd.sock");
        let mut sessions =
            PacketClient::new(urf::dial::dial_lazy(&format!("unix:{}", at.display())).unwrap());
        let backoff =
            urf::retry::Backoff::doubling(Duration::from_millis(10), Duration::from_millis(20));
        let (offered, _served) =
            tokio::join!(super::offered_ports(&mut sessions, backoff), async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                serve(&at, Engine::new(&["vhf", "uhf"], []).0)
            });
        assert_eq!(offered, ["vhf", "uhf"]);
    }
}
