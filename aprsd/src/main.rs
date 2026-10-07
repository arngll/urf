// SPDX-License-Identifier: ISC

//! aprsd — APRS on ukza's session interface: a digipeater, an IGate,
//! beacons and messaging, serving what it hears to noded.

mod gps_feed;
mod is_client;
mod serve;
mod task;

use anyhow::Context;
use aprsd::config::Daemon;
use aprsd::engine::Engine;
use packet_api::packet_client::PacketClient;
use tokio_util::sync::CancellationToken;

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).context("usage: aprsd <config.kdl>")?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let config = Daemon::parse(&text).with_context(|| format!("parsing {path}"))?;

    let _ = tracing_log::LogTracer::init();
    // Not `.init()`: the log bridge is installed above, by hand, and
    // with tracing-subscriber's `tracing-log` feature unified in from
    // elsewhere in the workspace, `init` would try to install another.
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .finish(),
    )?;

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(run(config))
}

/// A client of the engine at `address`: `unix:/path`, or the URL of
/// its TCP listener.
async fn dial(
    address: &str,
) -> Result<PacketClient<tonic::transport::Channel>, tonic::transport::Error> {
    let channel = match address.strip_prefix("unix:") {
        Some(path) => {
            let path = std::path::PathBuf::from(path);
            tonic::transport::Endpoint::from_static("http://unix.socket")
                .connect_with_connector(tower::service_fn(move |_: tonic::transport::Uri| {
                    let path = path.clone();
                    async move {
                        tokio::net::UnixStream::connect(path)
                            .await
                            .map(hyper_util::rt::TokioIo::new)
                    }
                }))
                .await?
        }
        None => tonic::transport::Endpoint::from_shared(address.to_owned())?.connect().await?,
    };
    Ok(PacketClient::new(channel))
}

async fn run(config: Daemon) -> anyhow::Result<()> {
    let mut sessions = dial(&config.engine)
        .await
        .with_context(|| format!("reaching the engine at {}", config.engine))?;
    let offered: Vec<String> = sessions
        .ports(packet_api::PortsRequest {})
        .await
        .context("asking the engine for its ports")?
        .into_inner()
        .ports
        .into_iter()
        .map(|p| p.name)
        .collect();
    let engine = Engine::for_service(&config.aprs, &offered);
    tracing::info!(
        "APRS as {} on ports {:?} through {}",
        config.aprs.id,
        engine.config().ports,
        config.engine
    );

    let cancel = CancellationToken::new();
    let uplink = config.aprs.igate.as_ref().map(|igate| {
        (
            is_client::IsClientConfig {
                host: igate.host.clone(),
                port: igate.port,
                id: config.aprs.id.clone(),
                passcode: igate.passcode,
                filter: igate.filter.clone(),
            },
            tokio::sync::mpsc::channel(64),
        )
    });
    let weather = match &config.aprs.weather {
        None => None,
        Some(weather) => Some(weather_api::weather_client::WeatherClient::new(
            aprsd::client::channel(&weather.address)
                .with_context(|| format!("reaching the weather server at {}", weather.address))?,
        )),
    };
    let handle = task::spawn(
        engine,
        sessions,
        uplink.as_ref().map(|(_, (tx, _))| tx.clone()),
        weather,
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
        .with_context(|| format!("binding {} for noded", config.serve))?;
    let at = listener.local_addr().unwrap_or(config.serve);
    tracing::info!("aprsd is serving noded on {at}");
    let serving = tonic::transport::Server::builder()
        .add_service(serve::Service::server(handle))
        .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener));

    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("installing the SIGTERM handler")?;
    tokio::select! {
        result = serving => result.context("serving noded")?,
        _ = tokio::signal::ctrl_c() => {}
        _ = sigterm.recv() => {}
    }
    tracing::info!("shutdown signal received");
    cancel.cancel();
    Ok(())
}
