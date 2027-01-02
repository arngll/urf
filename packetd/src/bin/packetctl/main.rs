// SPDX-License-Identifier: ISC

mod capture;
mod monitor;
mod plan;
mod query;
mod recv;
mod remote;
mod send;
mod test;

use anyhow::Context;
use clap::{Parser, Subcommand};
use packet_api::v1::ErrorReason;
use urf::ax25::wire::Path;
use urf::dial::{self, SocketPath};
use urf::netrom::routing::Quality;
use urf::netrom::wire::{Inp3Settings, NegativeLimit, NeighborSettings};
use urf::packet::identity::{File, Identity, Packetd};
use urf::packet::link::Mode;
use urf::packet::wire::Bounded;
use urf::packet::{self, Control};
use urf::port;
use urf::rose;
use urf::rose::MaxCalls;
use urf::rose::wire::Route;
use urf::station;
use urf::station::wire::{Neighbor, NeighborOptions, NeighborRemove, RouteAdd, RouteRemove};

use plan::Clients;

#[derive(Parser)]
#[command(
    name = "packetctl",
    about = "Set packetd's station identity, neighbors and routes, bring it up, show its ports, watch its frames, send and receive datagrams, test whether a station answers, and ask what it can do"
)]
struct Args {
    #[arg(long, default_value = "/etc/urf/packetctl.kdl")]
    config: std::path::PathBuf,

    #[arg(long)]
    control: Option<SocketPath>,

    #[arg(long, value_name = "ADDRESS")]
    server: Option<dial::Address>,

    #[arg(long)]
    check: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    Monitor(monitor::Command),
    Test(test::Command),
    Query(query::Command),
    Send(send::Command),
    Recv(recv::Command),
    #[command(flatten)]
    Control(ControlCommand),
}

#[derive(Subcommand)]
enum ControlCommand {
    Apply,
    Up,
    Identity,
    Neighbors,
    Routes,
    Ports,
    Neighbor {
        #[command(subcommand)]
        change: NeighborChange,
    },
    Route {
        #[command(subcommand)]
        change: RouteChange,
    },
}

#[derive(Subcommand)]
enum NeighborChange {
    Add(Settings),
    Remove {
        #[command(flatten)]
        neighbor: Named,
    },
}

#[derive(clap::Args)]
struct Settings {
    #[command(flatten)]
    neighbor: Named,
    #[arg(long)]
    via: Vec<String>,
    #[arg(long, num_args = 2, value_names = ["MODULATION", "FRAMING"])]
    mode: Vec<String>,
    #[arg(long)]
    netrom: bool,
    #[arg(long, requires = "netrom")]
    quality: Option<std::num::NonZeroU8>,
    #[arg(long, requires = "netrom")]
    inp3: bool,
    #[arg(long, requires = "inp3", value_name = "TIME|none")]
    negative_limit: Option<NegativeLimit>,
    #[arg(long, value_name = "CALLS")]
    max_calls: Option<u32>,
    #[arg(long = "option", value_name = "NAME")]
    options: Vec<String>,
}

#[derive(clap::Args)]
struct Named {
    neighbor: String,
    port: String,
}

#[derive(Subcommand)]
enum RouteChange {
    Add {
        #[command(flatten)]
        route: Prefixed,
    },
    Remove {
        #[command(flatten)]
        route: Prefixed,
    },
    Forget {
        node: String,
    },
}

#[derive(clap::Args)]
struct Prefixed {
    prefix: String,
    mask: u8,
    #[command(flatten)]
    through: Named,
}

#[derive(Debug, PartialEq, Eq)]
enum Change {
    NeighborAdd(Neighbor),
    NeighborRemove(NeighborRemove),
    RouteAdd(RouteAdd),
    RouteRemove(RouteRemove),
}

fn id(text: &str) -> anyhow::Result<station::Id> {
    text.parse::<station::Id>().map_err(|e| anyhow::anyhow!("{text}: {e}"))
}

impl Named {
    fn parse(&self) -> anyhow::Result<(station::Id, port::Name)> {
        let port =
            self.port.parse::<port::Name>().map_err(|e| anyhow::anyhow!("{}: {e}", self.port));
        Ok((id(&self.neighbor)?, port?))
    }
}

impl Settings {
    fn parse(&self) -> anyhow::Result<Neighbor> {
        let Self { neighbor, via, mode: named, max_calls, options, .. } = self;
        let (address, port) = neighbor.parse()?;
        let netrom = self.netrom.then(|| self.netrom_settings());
        let (via, mode) = (path(via)?, mode(named)?);
        let max_calls = max_calls.map(MaxCalls::try_from).transpose()?;
        let options = neighbor_options(options)?;
        Ok(Neighbor { port, address, via, mode, netrom, max_calls, options })
    }

    fn netrom_settings(&self) -> NeighborSettings {
        let quality = self.quality.and_then(|quality| Quality::new(quality.get()));
        let negative_limit = self.negative_limit.unwrap_or_default();
        NeighborSettings { quality, inp3: self.inp3.then_some(Inp3Settings { negative_limit }) }
    }
}

impl Prefixed {
    fn parse(&self) -> anyhow::Result<Route> {
        let Self { prefix, mask, through } = self;
        anyhow::ensure!((1..=10).contains(&prefix.len()), "{prefix}: a prefix is 1 to 10 digits");
        let digits = Bounded::new(u32::from(*mask))
            .with_context(|| format!("{mask}: a mask is 0 to 10 digits"))?;
        let address = format!("{prefix:0<10}")
            .parse::<rose::Address>()
            .map_err(|e| anyhow::anyhow!("{prefix}: {e}"))?;
        let (neighbor, port) = through.parse()?;
        Ok(Route { prefix: address, digits, neighbor, port })
    }
}

fn path(via: &[String]) -> anyhow::Result<Path> {
    digipeaters(via.iter().map(|hop| id(hop)).collect::<anyhow::Result<Vec<_>>>()?)
}

fn digipeaters(hops: Vec<station::Id>) -> anyhow::Result<Path> {
    Path::new(hops).map_err(|hops| anyhow::anyhow!("{} digipeaters: 8 is the most", hops.len()))
}

fn mode(named: &[String]) -> anyhow::Result<Option<Mode>> {
    let [modulation, framing] = named else { return Ok(None) };
    let modulation = modulation.parse().with_context(|| format!("{modulation}: no modulation"))?;
    let framing = framing.parse().with_context(|| format!("{framing}: no framing"))?;
    Ok(Some(Mode { modulation, framing }))
}

fn neighbor_options(named: &[String]) -> anyhow::Result<NeighborOptions> {
    let mut options = NeighborOptions::default();
    for name in named {
        options.add_named(name).map_err(|why| anyhow::anyhow!("{name}: {why}"))?;
    }
    Ok(options)
}

fn neighbor_change(change: NeighborChange) -> anyhow::Result<Change> {
    match change {
        NeighborChange::Add(settings) => Ok(Change::NeighborAdd(settings.parse()?)),
        NeighborChange::Remove { neighbor } => {
            let (address, port) = neighbor.parse()?;
            Ok(Change::NeighborRemove(NeighborRemove { port, address }))
        }
    }
}

fn route_change(change: RouteChange) -> anyhow::Result<Change> {
    Ok(match change {
        RouteChange::Add { route } => Change::RouteAdd(RouteAdd::Rose(route.parse()?)),
        RouteChange::Remove { route } => Change::RouteRemove(RouteRemove::Rose(route.parse()?)),
        RouteChange::Forget { node } => Change::RouteRemove(RouteRemove::Forget(id(&node)?)),
    })
}

fn read(path: &std::path::Path) -> anyhow::Result<File> {
    let text = std::fs::read_to_string(path).with_context(|| format!("{}", path.display()))?;
    File::parse(&text).with_context(|| format!("{}", path.display()))
}

async fn client(server: &dial::Address) -> anyhow::Result<packet::Handle> {
    let channel = dial::dial(server).await.with_context(|| format!("packetd at {server}"))?;
    packet::Handle::register_once(channel)
        .await
        .with_context(|| format!("packetd at {server} did not register a client"))
}

async fn reach(control: &SocketPath) -> anyhow::Result<Control> {
    let channel = dial::dial(&control.clone().into()).await;
    Ok(Control::over(channel.with_context(|| format!("packetd at {control}"))?))
}

impl Change {
    async fn make(self, control: &Control) -> Result<(), packet::Error> {
        match self {
            Self::NeighborAdd(neighbor) => control.neighbor_add(neighbor).await,
            Self::NeighborRemove(neighbor) => control.neighbor_remove(neighbor).await,
            Self::RouteAdd(route) => control.route_add(route).await,
            Self::RouteRemove(route) => control.route_remove(route).await,
        }
    }
}

fn packetd_stanza(config: &std::path::Path) -> anyhow::Result<Option<Packetd>> {
    let file = config.exists().then(|| read(config)).transpose()?;
    Ok(file.and_then(|file| file.packetd))
}

fn control_socket(args: &Args) -> anyhow::Result<SocketPath> {
    if let Some(given) = &args.control {
        return Ok(given.clone());
    }
    let named = packetd_stanza(&args.config)?;
    named.map(|packetd| packetd.control).with_context(|| {
        format!(
            "packetd's control socket is not known: give --control, or a packetd stanza in {}",
            args.config.display()
        )
    })
}

fn server_socket(args: &Args) -> anyhow::Result<dial::Address> {
    if let Some(given) = &args.server {
        return Ok(given.clone());
    }
    let named = packetd_stanza(&args.config)?;
    named.and_then(|packetd| packetd.server).with_context(|| {
        format!(
            "packetd's client socket is not known: give --server, or a server line in the \
             packetd stanza in {}",
            args.config.display()
        )
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Apply(Identity),
    Up,
    Identity,
    Neighbors,
    Routes,
    Ports,
    Change(Change),
}

impl ControlCommand {
    fn asked(self, config: &std::path::Path) -> anyhow::Result<Asked> {
        Ok(match self {
            Self::Apply => Asked::Apply(read(config)?.identity),
            Self::Up => Asked::Up,
            Self::Identity => Asked::Identity,
            Self::Neighbors => Asked::Neighbors,
            Self::Routes => Asked::Routes,
            Self::Ports => Asked::Ports,
            Self::Neighbor { change } => Asked::Change(neighbor_change(change)?),
            Self::Route { change } => Asked::Change(route_change(change)?),
        })
    }
}

impl Asked {
    async fn of(self, control: &Control) -> anyhow::Result<String> {
        Ok(match self {
            Self::Apply(identity) => {
                format!("generation {}\n", identity.apply(control).await.context("apply")?)
            }
            Self::Up => up(control).await?,
            Self::Identity => {
                plan::configured(&control.configuration().await.context("Configuration")?)
            }
            Self::Neighbors => plan::neighbors(&control.neighbors().await.context("NeighborStat")?),
            Self::Routes => plan::routes(&control.routes().await.context("RouteStat")?),
            Self::Ports => plan::ports(&control.ports().await.context("Ports")?),
            Self::Change(change) => {
                change.make(control).await?;
                String::new()
            }
        })
    }
}

async fn up(control: &Control) -> anyhow::Result<String> {
    let clients = match control.serve_clients().await {
        Ok(step) => Clients::Served(step),
        Err(why) if why.reason() == Some(ErrorReason::NotConfigured) => Clients::NoSocket,
        Err(why) => return Err(why).context("ServeClients"),
    };
    let ports = control.start_ports().await.context("StartPorts")?;
    Ok(plan::brought_up(clients, ports))
}

async fn run(mut args: Args) -> anyhow::Result<()> {
    if args.check {
        print!("{}", plan::describe(&read(&args.config)?.identity));
        return Ok(());
    }
    let command = match args.command.take() {
        Some(Command::Monitor(monitor)) => {
            return monitor.run(&server_socket(&args)?, &mut std::io::stdout()).await;
        }
        Some(Command::Test(test)) => {
            return test.run(&server_socket(&args)?, &mut std::io::stdout()).await;
        }
        Some(Command::Query(query)) => {
            return query.run(&server_socket(&args)?, &mut std::io::stdout()).await;
        }
        Some(Command::Send(send)) => {
            return send.run(&server_socket(&args)?, &mut std::io::stdout()).await;
        }
        Some(Command::Recv(recv)) => {
            return recv.run(&server_socket(&args)?, &mut std::io::stdout()).await;
        }
        Some(Command::Control(command)) => command,
        None => ControlCommand::Apply,
    };
    let asked = command.asked(&args.config)?;
    let control = reach(&control_socket(&args)?).await?;
    let said = asked.of(&control).await;
    print!("{}", said?);
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(run(args))
}

#[cfg(test)]
mod tests;
