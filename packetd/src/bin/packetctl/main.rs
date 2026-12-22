// SPDX-License-Identifier: ISC

mod plan;

use std::collections::BTreeSet;

use anyhow::Context;
use clap::{Parser, Subcommand};
use urf::packet;
use urf::packet::identity::{File, Identity};
use urf::types::netrom::routing::Quality;
use urf::types::{port, rose, station};
use urf::wire::Bounded;
use urf::wire::ax25::Path;
use urf::wire::link::Mode;
use urf::wire::netrom::NeighborSettings;
use urf::wire::rose::{Route, RouteEntry, Workaround};
use urf::wire::station::{Neighbor, NeighborOptions, NeighborRemove, RouteRemove};

const PACKETD: std::net::SocketAddr =
    std::net::SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 50052);

#[derive(Parser)]
#[command(name = "packetctl", about = "Set packetd's station identity, neighbors and routes")]
struct Args {
    #[arg(long, default_value = "/etc/urf/packetctl.kdl")]
    config: std::path::PathBuf,

    #[arg(long)]
    packetd: Option<urf::dial::Address>,

    #[arg(long)]
    check: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    Apply,
    Identity,
    Neighbors,
    Routes,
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
        #[arg(long = "option", value_name = "NAME")]
        options: Vec<String>,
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
    RouteAdd(RouteEntry),
    RouteRemove(RouteRemove),
}

fn id(text: &str) -> anyhow::Result<station::Id> {
    station::Id::try_from(text).map_err(|e| anyhow::anyhow!("{text}: {e}"))
}

impl Named {
    fn parse(&self) -> anyhow::Result<(station::Id, port::Name)> {
        let port = port::Name::parse(&self.port).map_err(|e| anyhow::anyhow!("{}: {e}", self.port));
        Ok((id(&self.neighbor)?, port?))
    }
}

impl Settings {
    fn parse(&self) -> anyhow::Result<Neighbor> {
        let Self { neighbor, via, mode: named, netrom, quality, inp3, options } = self;
        let (address, port) = neighbor.parse()?;
        let quality = quality.and_then(|quality| Quality::new(quality.get()));
        let netrom = netrom.then_some(NeighborSettings { quality, inp3: *inp3 });
        let (via, mode) = (path(via)?, mode(named)?);
        let options = neighbor_options(options)?;
        Ok(Neighbor { port, address, via, mode, netrom, options })
    }
}

impl Prefixed {
    fn parse(&self) -> anyhow::Result<Route> {
        let Self { prefix, mask, through } = self;
        anyhow::ensure!((1..=10).contains(&prefix.len()), "{prefix}: a prefix is 1 to 10 digits");
        let digits = Bounded::new(u32::from(*mask))
            .with_context(|| format!("{mask}: a mask is 0 to 10 digits"))?;
        let address = rose::Address::parse(&format!("{prefix:0<10}"))
            .map_err(|e| anyhow::anyhow!("{prefix}: {e}"))?;
        let (neighbor, port) = through.parse()?;
        Ok(Route { prefix: address, digits, neighbor, port })
    }
}

fn path(via: &[String]) -> anyhow::Result<Path> {
    let hops = via.iter().map(|hop| id(hop)).collect::<anyhow::Result<Vec<_>>>()?;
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

fn route_options(named: &[String]) -> anyhow::Result<BTreeSet<Workaround>> {
    let option = |name: &String| {
        Workaround::for_a_route(name).map_err(|why| anyhow::anyhow!("{name}: {why}"))
    };
    named.iter().map(option).collect()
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

fn route_entry(route: &Prefixed, options: &[String]) -> anyhow::Result<RouteEntry> {
    Ok(RouteEntry { route: route.parse()?, options: route_options(options)? })
}

fn route_change(change: RouteChange) -> anyhow::Result<Change> {
    Ok(match change {
        RouteChange::Add { route, options } => Change::RouteAdd(route_entry(&route, &options)?),
        RouteChange::Remove { route } => Change::RouteRemove(RouteRemove::Rose(route.parse()?)),
        RouteChange::Forget { node } => Change::RouteRemove(RouteRemove::Forget(id(&node)?)),
    })
}

fn read(path: &std::path::Path) -> anyhow::Result<File> {
    let text = std::fs::read_to_string(path).with_context(|| format!("{}", path.display()))?;
    File::parse(&text).with_context(|| format!("{}", path.display()))
}

async fn attach(packetd: &urf::dial::Address) -> anyhow::Result<packet::Handle> {
    let channel =
        urf::dial::dial(packetd).await.with_context(|| format!("packetd at {packetd}"))?;
    Ok(packet::Handle::register(channel).await?)
}

impl Change {
    async fn make(self, handle: &packet::Handle) -> Result<(), packet::Error> {
        match self {
            Self::NeighborAdd(neighbor) => handle.neighbor_add(neighbor).await,
            Self::NeighborRemove(neighbor) => handle.neighbor_remove(neighbor).await,
            Self::RouteAdd(route) => handle.route_add(route).await,
            Self::RouteRemove(route) => handle.route_remove(route).await,
        }
    }
}

fn packetd(args: &Args) -> anyhow::Result<urf::dial::Address> {
    if let Some(given) = &args.packetd {
        return Ok(given.clone());
    }
    let file = args.config.exists().then(|| read(&args.config)).transpose()?;
    Ok(file.and_then(|file| file.packetd).unwrap_or_else(|| PACKETD.into()))
}

#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Apply(Identity),
    Identity,
    Neighbors,
    Routes,
    Change(Change),
}

impl Command {
    fn asked(self, config: &std::path::Path) -> anyhow::Result<Asked> {
        Ok(match self {
            Self::Apply => Asked::Apply(read(config)?.identity),
            Self::Identity => Asked::Identity,
            Self::Neighbors => Asked::Neighbors,
            Self::Routes => Asked::Routes,
            Self::Neighbor { change } => Asked::Change(neighbor_change(change)?),
            Self::Route { change } => Asked::Change(route_change(change)?),
        })
    }
}

impl Asked {
    async fn of(self, handle: &packet::Handle) -> anyhow::Result<String> {
        Ok(match self {
            Self::Apply(identity) => {
                format!("generation {}\n", identity.apply(handle).await.context("apply")?)
            }
            Self::Identity => {
                plan::configured(&handle.configuration().await.context("Configuration")?)
            }
            Self::Neighbors => plan::neighbors(&handle.neighbors().await.context("NeighborStat")?),
            Self::Routes => plan::routes(&handle.routes().await.context("RouteStat")?),
            Self::Change(change) => {
                change.make(handle).await?;
                String::new()
            }
        })
    }
}

async fn run(mut args: Args) -> anyhow::Result<()> {
    if args.check {
        print!("{}", plan::describe(&read(&args.config)?.identity));
        return Ok(());
    }
    let asked = args.command.take().unwrap_or(Command::Apply).asked(&args.config)?;
    let handle = attach(&packetd(&args)?).await?;
    let said = asked.of(&handle).await;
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
