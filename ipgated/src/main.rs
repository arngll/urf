// SPDX-License-Identifier: ISC

mod arngll;
mod arp;
mod ax25;
mod circuits;
mod config;
mod device;
mod ethernet;
mod fib;
mod groups;
mod hosts;
mod interface;
mod ip;
mod lines;
mod netrom;
#[cfg(all(
    test,
    any(
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "illumos",
        target_os = "linux",
        target_os = "netbsd",
        target_os = "openbsd"
    )
))]
mod operator;
mod resolve;
mod rose;
mod sixlowpan;

use anyhow::Context;
use urf::interface::Name;

use config::Config;

#[derive(clap::Parser)]
#[command(name = "ipgated")]
struct Args {
    config: std::path::PathBuf,
}

fn main() -> anyhow::Result<()> {
    let args = <Args as clap::Parser>::parse();
    let config = urf::kdl::read(&args.config, Config::parse)?;
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let _telemetry =
            urf::telemetry::init("ipgated", &urf::telemetry::TelemetryConfig::default())?;
        let _meters = config
            .telemetry
            .then(urf::telemetry::meter_provider)
            .transpose()
            .context("starting OpenTelemetry metrics")?;
        run(config).await
    })
}

#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "macos",
    target_os = "illumos"
))]
const OPENING_MTU: u16 = 256;

#[cfg(target_os = "linux")]
type Linux =
    interface::Parts<device::Tun, fib::linux::Netlink, fib::linux::Changes, interface::Tokio>;

#[cfg(target_os = "linux")]
async fn open(name: &Name, kind: device::Kind) -> anyhow::Result<Linux> {
    let mtu = device::Mtu::new(OPENING_MTU).context("the opening MTU")?;
    let device = device::Tun::open(name, mtu, kind).context("opening the device")?;
    let (kernel, changes) =
        fib::linux::Netlink::open(name).await.context("asking the kernel for routes")?;
    Ok(interface::Parts { device, kernel, changes, clock: interface::Tokio })
}

#[cfg(any(
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "macos",
    target_os = "illumos"
))]
type Route =
    interface::Parts<device::Tun, fib::route::RouteSocket, fib::route::Changes, interface::Tokio>;

#[cfg(any(
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "macos",
    target_os = "illumos"
))]
async fn open(name: &Name, kind: device::Kind) -> anyhow::Result<Route> {
    let mtu = device::Mtu::new(OPENING_MTU).context("the opening MTU")?;
    let device = device::Tun::open(name, mtu, kind).context("opening the device")?;
    let (kernel, changes) =
        fib::route::RouteSocket::open(name).context("asking the kernel for routes")?;
    Ok(interface::Parts { device, kernel, changes, clock: interface::Tokio })
}

#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "macos",
    target_os = "illumos"
))]
async fn run(config: Config) -> anyhow::Result<()> {
    let signals = urf::shutdown::Signals::register().context("installing the signal handlers")?;
    let channel = urf::dial::dial_lazy(&config.daemon);
    let mut running = Vec::new();
    for interface in config.interfaces {
        let name = interface.name.clone();
        let kind = match interface.tap {
            true => device::Kind::Tap(ethernet::own(&interface.link)),
            false => device::Kind::Tun,
        };
        match open(&name, kind).await {
            Ok(parts) => {
                let handle = interface::start(interface, channel.clone(), parts);
                running.push((name, handle));
            }
            Err(why) => tracing::error!("{name}: {why:#}"),
        }
    }
    tracing::info!("ipgated up: {} interface(s) through {}", running.len(), config.daemon);
    signals.received().await;
    for (name, handle) in running {
        if let Some(counts) = handle.counts().await {
            tracing::info!("{name} counted {counts:?}");
        }
    }
    Ok(())
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "macos",
    target_os = "illumos"
)))]
async fn run(_: Config) -> anyhow::Result<()> {
    anyhow::bail!("ipgated has no device for this system yet")
}
