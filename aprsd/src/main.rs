// SPDX-License-Identifier: ISC

//! aprsd runs APRS on packetd's session interface: an IGate, beacons and
//! messaging.  It serves the stations it hears to ubbnode.

mod gps_feed;
mod handle;
mod heard;
mod is_client;
mod serve;
mod task;

use anyhow::Context;
use aprsd::config::{AprsConfig, AprsWeather, Daemon};
use aprsd::igate::Igate;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use urf::packet;
use urf::types::port;
use urf::wire::link::Port;
use weather_api::weather_client::WeatherClient;

#[derive(clap::Parser)]
#[command(name = "aprsd")]
struct Args {
    config: std::path::PathBuf,
    #[arg(long, help = "Check the configuration, say what would run, and exit")]
    check: bool,
    #[arg(long, help = "Write the address it serves ubbnode at to this file, as JSON")]
    port_file: Option<camino::Utf8PathBuf>,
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
        run(config, args.port_file.as_deref()).await
    })
}

const FIRST_RETRY: std::time::Duration = std::time::Duration::from_millis(100);
const LONGEST_RETRY: std::time::Duration = std::time::Duration::from_secs(30);

fn on_the_air(ports: Vec<Port>) -> Vec<port::Name> {
    ports.into_iter().map(|port| port.name).filter(|name| !name.is_local()).collect()
}

async fn registered(
    channel: tonic::transport::Channel,
    mut backoff: urf::retry::Backoff,
) -> (packet::Handle, Vec<port::Name>) {
    backoff
        .until_ok("packetd is out of reach", || {
            let channel = channel.clone();
            async move {
                let packet = packet::Handle::register(channel).await?;
                let ports = packet.ports().await?;
                let names = on_the_air(ports);
                Ok::<_, packet::Error>((packet, names))
            }
        })
        .await
}

fn forget_killed(aprs: &mut AprsConfig) -> anyhow::Result<()> {
    if let Some(path) = &aprs.killed_objects {
        let killed = aprsd::killed::load(path)
            .with_context(|| format!("reading killed objects from {}", path.display()))?;
        aprs.objects.retain(|object| !killed.contains(object.name.as_str()));
    }
    Ok(())
}

type Uplink =
    (is_client::IsClientConfig, (mpsc::Sender<bytes::Bytes>, mpsc::Receiver<bytes::Bytes>));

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
) -> Option<WeatherClient<tonic::transport::Channel>> {
    weather.map(|weather| WeatherClient::new(urf::dial::dial_lazy(&weather.address)))
}

async fn listening(
    serve: std::net::SocketAddr,
    port_file: Option<&camino::Utf8Path>,
) -> anyhow::Result<tokio::net::TcpListener> {
    let listener = tokio::net::TcpListener::bind(serve)
        .await
        .with_context(|| format!("binding {serve} for ubbnode"))?;
    let at = listener.local_addr()?;
    tracing::info!("aprsd is serving ubbnode on {at}");
    let mut listeners = urf::port_file::Listeners::default();
    listeners.add("aprs", at);
    listeners.publish(port_file)?;
    Ok(listener)
}

async fn run(mut config: Daemon, port_file: Option<&camino::Utf8Path>) -> anyhow::Result<()> {
    let channel = urf::dial::dial_lazy(&config.packetd);
    let (packet, offered) =
        registered(channel, urf::retry::Backoff::doubling(FIRST_RETRY, LONGEST_RETRY)).await;
    forget_killed(&mut config.aprs)?;
    let igate = Igate::for_service(&config.aprs, &offered);
    tracing::info!(
        "APRS as {} on ports {:?} through {}",
        config.aprs.id,
        igate.config().ports,
        config.packetd
    );

    let cancel = CancellationToken::new();
    let uplink = uplink(&config.aprs);
    let weather = weather_client(config.aprs.weather.as_ref());
    let handle = task::spawn(
        igate,
        packet,
        uplink.as_ref().map(|(_, (tx, _))| tx.clone()),
        weather,
        config.aprs.killed_objects.clone(),
        cancel.child_token(),
    )
    .await?;
    if let Some(gps) = &config.aprs.gps {
        tracing::info!("GPS: following {}:{}", gps.host, gps.port);
        gps_feed::spawn(gps.host.clone(), gps.port, handle.clone(), cancel.child_token());
    }
    if let Some((cfg, (_, rx))) = uplink {
        tracing::info!("APRS-IS: client connecting to {}:{}", cfg.host, cfg.port);
        is_client::spawn_is_client(cfg, handle.is_lines(), rx, cancel.child_token());
    }

    let listener = listening(config.serve, port_file).await?;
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
    use urf::types::port;
    use urf::wire::link::{Offers, Port};

    #[test]
    fn the_loopback_is_not_a_port_aprs_is_heard_on() {
        let vhf = port::Name::parse("vhf").unwrap();
        let port = |name| Port {
            name,
            offers: Offers::Wire,
            bit_rate: 1200,
            largest_frame: 330,
            arngll_protocol: None,
        };
        assert_eq!(super::on_the_air(vec![port(vhf.clone()), port(port::Name::local())]), [vhf]);
    }
}
