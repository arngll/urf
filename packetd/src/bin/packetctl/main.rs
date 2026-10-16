// SPDX-License-Identifier: ISC

mod file;
mod plan;

use anyhow::Context;
use clap::{Parser, Subcommand};
use packet_api::v1;
use urf::packet;
use urf::types::{port, rose, station};

const PACKETD: &str = "http://127.0.0.1:50052";

#[derive(Parser)]
#[command(name = "packetctl", about = "Set packetd's station identity and static routes")]
struct Args {
    #[arg(long, default_value = "/etc/urf/packetctl.kdl")]
    config: std::path::PathBuf,

    #[arg(long)]
    packetd: Option<String>,

    #[arg(long)]
    check: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    Apply,
    Identity,
    Routes,
    Route {
        #[command(subcommand)]
        change: Change,
    },
}

#[derive(Subcommand)]
enum Change {
    Add {
        #[command(subcommand)]
        route: Route,
    },
    Remove {
        #[command(subcommand)]
        route: Route,
    },
    Forget {
        node: String,
    },
}

#[derive(Subcommand, Clone)]
enum Route {
    Netrom {
        neighbour: String,
        port: String,
        #[arg(default_value_t = 0)]
        quality: u8,
        #[arg(long)]
        inp3: bool,
    },
    Rose {
        prefix: String,
        mask: u8,
        neighbour: String,
        port: String,
    },
}

fn id(text: &str) -> anyhow::Result<station::Id> {
    station::Id::try_from(text).map_err(|e| anyhow::anyhow!("{text}: {e}"))
}

fn port_name(text: &str) -> anyhow::Result<port::Name> {
    port::Name::parse(text).map_err(|e| anyhow::anyhow!("{text}: {e}"))
}

fn netrom(
    neighbour: &str,
    port: &str,
    quality: u8,
    inp3: bool,
) -> anyhow::Result<v1::netrom::Route> {
    Ok(v1::netrom::Route {
        neighbour: Some(id(neighbour)?.into()),
        port: port_name(port)?.to_string(),
        quality: u32::from(quality),
        inp3,
    })
}

fn rose_route(
    prefix: &str,
    mask: u8,
    neighbour: &str,
    port: &str,
) -> anyhow::Result<v1::rose::Route> {
    anyhow::ensure!((1..=10).contains(&prefix.len()), "{prefix}: a prefix is 1 to 10 digits");
    anyhow::ensure!(mask <= 10, "{mask}: a mask is 0 to 10 digits");
    let address = rose::Address::parse(&format!("{prefix:0<10}"))
        .map_err(|e| anyhow::anyhow!("{prefix}: {e}"))?;
    Ok(v1::rose::Route {
        prefix: Some(address.into()),
        digits: u32::from(mask),
        neighbour: Some(id(neighbour)?.into()),
        port: port_name(port)?.to_string(),
    })
}

fn read(path: &std::path::Path) -> anyhow::Result<file::File> {
    let text = std::fs::read_to_string(path).with_context(|| format!("{}", path.display()))?;
    file::File::parse(&text).with_context(|| format!("{}", path.display()))
}

async fn attach(url: &str) -> anyhow::Result<packet::Handle> {
    let channel = urf::dial::dial(url).await.with_context(|| format!("packetd at {url}"))?;
    Ok(packet::Handle::register(channel).await?)
}

async fn apply(handle: &packet::Handle, file: &file::File) -> anyhow::Result<()> {
    let applied = handle.configure(file.identity()).await.context("Configure")?;
    let wanted = file.routes();
    let tables = handle.route_stat().await.context("RouteStat")?;
    for stale in plan::stale(&tables, &wanted) {
        handle
            .route_remove(v1::RouteRemoveRequest { protocol: Some(stale) })
            .await
            .context("RouteRemove")?;
    }
    for route in wanted {
        handle
            .route_add(v1::RouteAddRequest { protocol: Some(route) })
            .await
            .context("RouteAdd")?;
    }
    println!("generation {}", applied.generation);
    Ok(())
}

async fn change(handle: &packet::Handle, change: Change) -> anyhow::Result<()> {
    use v1::route_add_request::Protocol as Add;
    use v1::route_remove_request::Protocol as Remove;
    match change {
        Change::Add { route: Route::Netrom { neighbour, port, quality, inp3 } } => {
            let route = netrom(&neighbour, &port, quality, inp3)?;
            handle.route_add(v1::RouteAddRequest { protocol: Some(Add::Netrom(route)) }).await?;
        }
        Change::Add { route: Route::Rose { prefix, mask, neighbour, port } } => {
            let route = rose_route(&prefix, mask, &neighbour, &port)?;
            handle.route_add(v1::RouteAddRequest { protocol: Some(Add::Rose(route)) }).await?;
        }
        Change::Remove { route: Route::Netrom { neighbour, port, quality, inp3 } } => {
            let route = netrom(&neighbour, &port, quality, inp3)?;
            handle
                .route_remove(v1::RouteRemoveRequest { protocol: Some(Remove::Netrom(route)) })
                .await?;
        }
        Change::Remove { route: Route::Rose { prefix, mask, neighbour, port } } => {
            let route = rose_route(&prefix, mask, &neighbour, &port)?;
            handle
                .route_remove(v1::RouteRemoveRequest { protocol: Some(Remove::Rose(route)) })
                .await?;
        }
        Change::Forget { node } => {
            let forget = v1::netrom::Forget { node: Some(id(&node)?.into()) };
            handle
                .route_remove(v1::RouteRemoveRequest { protocol: Some(Remove::Forget(forget)) })
                .await?;
        }
    }
    Ok(())
}

fn url(args: &Args, file: Option<&file::File>) -> String {
    args.packetd
        .clone()
        .or_else(|| file.and_then(|f| f.packetd.clone()))
        .unwrap_or_else(|| PACKETD.to_owned())
}

async fn run(mut args: Args) -> anyhow::Result<()> {
    let command = args.command.take().unwrap_or(Command::Apply);
    if args.check {
        let file = read(&args.config)?;
        print!("{}", plan::describe(&file.identity(), &file.routes()));
        return Ok(());
    }
    if let Command::Apply = command {
        let file = read(&args.config)?;
        let handle = attach(&url(&args, Some(&file))).await?;
        let done = apply(&handle, &file).await;
        let _ = handle.unregister().await;
        return done;
    }
    let file = args.config.exists().then(|| read(&args.config)).transpose()?;
    let handle = attach(&url(&args, file.as_ref())).await?;
    let done = match command {
        Command::Identity => match handle.configuration().await.context("Configuration") {
            Ok(reply) => {
                print!("{}", plan::configured(&reply));
                Ok(())
            }
            Err(e) => Err(e),
        },
        Command::Routes => match handle.route_stat().await.context("RouteStat") {
            Ok(reply) => {
                print!("{}", plan::tables(&reply));
                Ok(())
            }
            Err(e) => Err(e),
        },
        Command::Route { change: what } => change(&handle, what).await,
        Command::Apply => Ok(()),
    };
    let _ = handle.unregister().await;
    done
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(run(args))
}

#[cfg(test)]
mod tests;
