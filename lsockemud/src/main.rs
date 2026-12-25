// SPDX-License-Identifier: ISC

mod associations;
mod circuit;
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

use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use rax25_wire::monotonic;
use tokio::sync::watch;
use urf::packet;
use urf::service::Program;
use urf::stationd::lookup::Service;

use config::{Config, Neighbors, User};
use interfaces::Interfaces;
use pair::Charge;
use socket::Host;

struct Packetd {
    sessions: urf::dial::Address,
    control: Option<urf::dial::SocketPath>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut program = Program::started("lsockemud").await.context(
        "lsockemud is a service that stationd starts, for a configuration with an lsockemud stanza",
    )?;
    let config = Config::parse(&program.stanza).context("the lsockemud stanza")?;
    let control = config::control(&program.stanza, &config).context("the lsockemud stanza")?;
    let Config { socket, interfaces, users, neighbors, allow_routing_updates: _ } = config;
    let interfaces = Interfaces::new(interfaces);
    let shadowed = interfaces.shadowed().context("asking the kernel for its interfaces")?;
    if let Some(interface) = shadowed {
        anyhow::bail!(
            "the kernel has an interface named {}, which the configuration also gives lsockemud; \
             librax25 asks the kernel first, so programs would never reach lsockemud's",
            interface.name
        );
    }
    let sessions =
        program.station.lookup().find(Service::Packetd).await.context("cannot find packetd")?;
    let packetd = Packetd { sessions, control };
    run(&mut program, packetd, &socket, Arc::new(interfaces), users, neighbors).await
}

async fn at_the_stations_addresses(
    interfaces: &Interfaces,
    mut packetd: watch::Receiver<Option<packet::Handle>>,
) -> anyhow::Result<()> {
    if !interfaces.need_the_stations_addresses() {
        return Ok(());
    }
    let packetd = packetd.wait_for(Option::is_some).await?.clone().context("attaching packetd")?;
    let configuration =
        packetd.configuration().await.context("reading the station's configuration")?;
    if let Some(elsewhere) = interfaces.elsewhere(&configuration.identity) {
        anyhow::bail!("{elsewhere}");
    }
    Ok(())
}

fn control(at: &urf::dial::SocketPath) -> packet::Control {
    packet::Control::over(urf::dial::dial_lazy(&at.clone().into()))
}

async fn run(
    program: &mut Program,
    at: Packetd,
    socket: &Path,
    interfaces: Arc<Interfaces>,
    users: Vec<User>,
    neighbors: Neighbors,
) -> anyhow::Result<()> {
    let shown = socket.display();
    let packetd = serve::attach(&at.sessions);
    tokio::select! {
        checked = at_the_stations_addresses(&interfaces, packetd.clone()) => checked?,
        () = program.told_to_stop() => return Ok(()),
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
        control: at.control.as_ref().map(control),
        charge,
        clock: monotonic,
    };
    let table = serve::start(socket, host, interfaces, packetd)
        .with_context(|| format!("serving {shown}"))?;
    let Packetd { sessions, control } = &at;
    let routing = match control {
        Some(control) => format!("routes changed at {control}"),
        None => "routing updates refused".to_owned(),
    };
    tracing::info!("lsockemud up: serving {shown} through {sessions}, {routing}");
    program.told_to_stop().await;
    tracing::info!("{} socket(s) open", table.live().borrow().len());
    Ok(())
}
