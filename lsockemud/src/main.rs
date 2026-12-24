// SPDX-License-Identifier: ISC

mod associations;
mod circuit;
mod clock;
mod config;
mod datagram;
mod files;
mod interfaces;
mod linux;
mod monitor;
mod names;
mod pair;
mod routes;
mod serve;
mod socket;
#[cfg(test)]
mod testing;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use tokio::sync::watch;
use urf::packet;

use config::{Config, Daemon, Neighbors, User};
use interfaces::Interfaces;
use pair::Charge;
use socket::Host;

#[derive(clap::Parser)]
#[command(name = "lsockemud")]
struct Args {
    config: PathBuf,
    #[arg(long, help = "Check the configuration, say what would run, and exit")]
    check: bool,
}

fn main() -> anyhow::Result<()> {
    let args = <Args as clap::Parser>::parse();
    let Config { daemon, socket, interfaces, users, neighbors } =
        urf::kdl::read(&args.config, Config::parse)?;
    let interfaces = Interfaces::new(interfaces);
    let shadowed = interfaces.shadowed().context("asking the kernel for its interfaces")?;
    if let Some(interface) = shadowed {
        anyhow::bail!(
            "the kernel has an interface named {}, which the configuration also gives lsockemud; \
             librax25 asks the kernel first, so programs would never reach lsockemud's",
            interface.name
        );
    }
    if args.check {
        show(&daemon, &socket, &interfaces, &users, &neighbors);
        return Ok(());
    }

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let _telemetry =
            urf::telemetry::init("lsockemud", &urf::telemetry::TelemetryConfig::default())?;
        run(&daemon, &socket, Arc::new(interfaces), users, neighbors).await
    })
}

fn show(
    daemon: &Daemon,
    socket: &Path,
    interfaces: &Interfaces,
    users: &[User],
    neighbors: &Neighbors,
) {
    println!("daemon: {daemon}");
    println!("socket: {}", socket.display());
    for interface in interfaces.iter() {
        println!("interface {interface}");
    }
    for user in users {
        println!("{user}");
    }
    print!("{neighbors}");
}

async fn at_the_stations_addresses(
    interfaces: &Interfaces,
    mut packetd: watch::Receiver<Option<packet::Handle>>,
) -> anyhow::Result<()> {
    if !interfaces.has_netrom() {
        return Ok(());
    }
    let packetd = packetd.wait_for(Option::is_some).await?.clone().context("attaching packetd")?;
    let configuration =
        packetd.configuration().await.context("reading the station's configuration")?;
    if let Some((interface, address)) = interfaces.not_at(configuration.identity.netrom.as_ref()) {
        anyhow::bail!(
            "interface {} has the NET/ROM address {address}, which is not one of the station's; \
             add `own_address \"{address}\"` to the `netrom` block of the station's configuration",
            interface.name
        );
    }
    Ok(())
}

fn control(at: urf::dial::SocketPath) -> packet::Control {
    packet::Control::over(urf::dial::dial_lazy(&at.into()))
}

async fn run(
    daemon: &Daemon,
    socket: &Path,
    interfaces: Arc<Interfaces>,
    users: Vec<User>,
    neighbors: Neighbors,
) -> anyhow::Result<()> {
    let mut signals =
        urf::shutdown::Signals::register().context("installing the signal handlers")?;
    let shown = socket.display();
    let packetd = serve::attach(&daemon.address);
    tokio::select! {
        checked = at_the_stations_addresses(&interfaces, packetd.clone()) => checked?,
        _ = signals.next() => return Ok(()),
    }
    let charge = Charge::measure(linux::ax25::FULL)
        .context("measuring what a socket pair charges for a message")?;
    let ax25 = names::Handle::start(packetd.clone());
    let netrom = names::Handle::start(packetd.clone());
    let rose = names::Handle::start(packetd.clone());
    let (interfaces, current) = watch::channel(interfaces);
    let host = Host {
        interfaces: current,
        associations: associations::Handle::new(users),
        neighbors: Arc::new(neighbors),
        ax25,
        netrom,
        rose,
        packetd: packetd.clone(),
        control: daemon.control.clone().map(control),
        charge,
        clock: clock::monotonic,
    };
    let table = serve::start(socket, host, interfaces, packetd)
        .with_context(|| format!("serving {shown}"))?;
    tracing::info!("lsockemud up: serving {shown} through {daemon}");
    signals.received().await;
    tracing::info!("shutdown signal received; {} socket(s) open", table.live().borrow().len());
    Ok(())
}
