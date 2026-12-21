// SPDX-License-Identifier: ISC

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

use config::{Config, User};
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

fn read(path: &Path) -> anyhow::Result<Config> {
    let shown = path.display();
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {shown}"))?;
    Config::parse(&text).with_context(|| format!("parsing {shown}"))
}

fn main() -> anyhow::Result<()> {
    let args = <Args as clap::Parser>::parse();
    let Config { daemon, socket, interfaces, users } = read(&args.config)?;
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
        println!("daemon: {daemon}");
        println!("socket: {}", socket.display());
        for interface in interfaces.iter() {
            println!("interface {interface}");
        }
        for user in &users {
            println!("{user}");
        }
        return Ok(());
    }

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let _telemetry =
            urf::telemetry::init("lsockemud", &urf::telemetry::TelemetryConfig::default())?;
        run(&daemon, &socket, Arc::new(interfaces), users).await
    })
}

async fn run(
    daemon: &urf::dial::Address,
    socket: &Path,
    interfaces: Arc<Interfaces>,
    users: Vec<User>,
) -> anyhow::Result<()> {
    let signals = urf::shutdown::Signals::register().context("installing the signal handlers")?;
    let shown = socket.display();
    let packetd = serve::attach(daemon);
    let charge = Charge::measure(linux::ax25::FULL)
        .context("measuring what a socket pair charges for a message")?;
    let names = names::Handle::start(packetd.clone());
    let netrom = names::Handle::start(packetd.clone());
    let rose = names::Handle::start(packetd.clone());
    let users = users.into();
    let host = Host {
        interfaces,
        users,
        names,
        netrom,
        rose,
        packetd: packetd.clone(),
        charge,
        clock: clock::monotonic,
    };
    let table = serve::start(socket, host, packetd).with_context(|| format!("serving {shown}"))?;
    tracing::info!("lsockemud up: serving {shown} through {daemon}");
    signals.received().await;
    tracing::info!("shutdown signal received; {} socket(s) open", table.live().borrow().len());
    Ok(())
}
