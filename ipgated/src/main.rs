// SPDX-License-Identifier: ISC

mod ax25;
mod config;
mod device;
mod fib;
#[cfg_attr(not(test), expect(dead_code))]
mod hosts;
mod interface;
#[cfg_attr(not(test), expect(dead_code))]
mod netrom;
mod resolve;

use anyhow::Context;

use config::Config;

#[derive(clap::Parser)]
#[command(name = "ipgated")]
struct Args {
    config: std::path::PathBuf,
}

fn main() -> anyhow::Result<()> {
    let args = <Args as clap::Parser>::parse();
    let shown = args.config.display();
    let text = std::fs::read_to_string(&args.config).with_context(|| format!("reading {shown}"))?;
    let config = Config::parse(&text).with_context(|| format!("parsing {shown}"))?;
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

#[cfg(target_os = "linux")]
const OPENING_MTU: u16 = 256;

#[cfg(target_os = "linux")]
type Linux =
    interface::Parts<device::Tun, fib::linux::Netlink, fib::linux::Changes, interface::Tokio>;

#[cfg(target_os = "linux")]
async fn open(name: &config::Name) -> anyhow::Result<Linux> {
    let mtu = device::Mtu::new(OPENING_MTU).context("the opening MTU")?;
    let device = device::Tun::open(name, mtu).context("opening the device")?;
    let (kernel, changes) =
        fib::linux::Netlink::open(name).await.context("asking the kernel for routes")?;
    Ok(interface::Parts { device, kernel, changes, clock: interface::Tokio })
}

#[cfg(target_os = "linux")]
async fn run(config: Config) -> anyhow::Result<()> {
    let signals = urf::shutdown::Signals::register().context("installing the signal handlers")?;
    let channel = urf::dial::dial_lazy(&config.daemon);
    let mut running = Vec::new();
    for interface in config.interfaces {
        let name = interface.name;
        let config::Link::Ax25(ax25) = interface.link else {
            tracing::error!("{name}: NET/ROM interfaces are not carried yet");
            continue;
        };
        match open(&name).await {
            Ok(parts) => {
                let handle = interface::start(name.clone(), ax25, channel.clone(), parts);
                running.push((name, handle));
            }
            Err(why) => tracing::error!("{name}: {why:#}"),
        }
    }
    tracing::info!("ipgated up: {} interface(s) through {}", running.len(), config.daemon);
    signals.received().await;
    for (name, handle) in running {
        if let Some(counts) = handle.counts().await {
            tracing::info!("{name} dropped {counts:?}");
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
async fn run(_: Config) -> anyhow::Result<()> {
    anyhow::bail!("ipgated has no device for this system yet")
}
