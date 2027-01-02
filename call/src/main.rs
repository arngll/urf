// SPDX-License-Identifier: ISC

mod circuit;
mod conversation;
mod destination;
mod files;
mod plain;
mod screen;
mod terminal;
mod text;

use std::io::IsTerminal;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use jiff::tz::TimeZone;
use urf::packet::identity::File;
use urf::transport::target::Target;
use urf::{dial, station};

use circuit::{Asked, Call};
use destination::NotCalled;
use files::Files;

const NOT_CONNECTED: u8 = 1;
const WRONG_ARGUMENTS: u8 = 2;

#[derive(Parser)]
#[command(name = "call", about = "Call a station over AX.25, NET/ROM or ROSE")]
struct Args {
    #[arg(long, value_name = "ADDRESS")]
    from: Option<station::Id>,

    #[arg(long, value_name = "ADDRESS")]
    server: Option<dial::Address>,

    #[arg(long, value_name = "FILE", default_value = "/etc/urf/packetctl.kdl")]
    config: PathBuf,

    #[arg(long)]
    plain: bool,

    #[arg(long, value_name = "SECONDS")]
    idle: Option<NonZeroU64>,

    #[arg(required = true, value_name = "DESTINATION")]
    destination: Vec<String>,
}

#[derive(Debug)]
struct Settings {
    server: dial::Address,
    from: station::Id,
    target: Target,
}

#[derive(Debug)]
struct Failed {
    status: u8,
    why: String,
}

impl Failed {
    fn wrong(why: impl Into<String>) -> Self {
        Self { status: WRONG_ARGUMENTS, why: why.into() }
    }

    fn not_connected(why: impl Into<String>) -> Self {
        Self { status: NOT_CONNECTED, why: why.into() }
    }
}

impl From<NotCalled> for Failed {
    fn from(why: NotCalled) -> Self {
        match why {
            NotCalled::NoPort { .. } => Self::wrong(why.to_string()),
            NotCalled::NoRoute(why) => Self::not_connected(why),
        }
    }
}

fn read(config: &Path) -> Result<Option<File>, String> {
    let named = |why: &dyn std::fmt::Display| format!("{}: {why}", config.display());
    if !config.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(config).map_err(|why| named(&why))?;
    File::parse(&text).map(Some).map_err(|why| named(&why))
}

impl Args {
    fn without_a_screen(&self, terminal: bool) -> Result<bool, Failed> {
        let plain = self.plain || !terminal;
        if self.idle.is_some() && !plain {
            return Err(Failed::wrong("--idle is for a call without a screen: give --plain too"));
        }
        Ok(plain)
    }

    fn settings(&self) -> Result<Settings, String> {
        let target = destination::parse(&self.destination)?;
        let (from, server) = match (self.from, self.server.clone()) {
            (Some(from), Some(server)) => (Some(from), Some(server)),
            (from, server) => {
                let file = read(&self.config)?;
                let operator = file.as_ref().and_then(|file| file.operator);
                let named = file.and_then(|file| file.packetd).and_then(|packetd| packetd.server);
                (from.or(operator), server.or(named))
            }
        };
        let config = self.config.display();
        let from = from.ok_or_else(|| {
            format!("no address to call from: give --from, or an operator line in {config}")
        })?;
        let server = server.ok_or_else(|| {
            format!(
                "packetd's client socket is not known: give --server, or a server line in the \
                 packetd stanza in {config}"
            )
        })?;
        Ok(Settings { server, from, target })
    }
}

async fn run(args: Args) -> Result<bool, Failed> {
    let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let plain = args.without_a_screen(terminal)?;
    let Settings { server, from, target } = args.settings().map_err(Failed::wrong)?;
    let packetd = circuit::client(&server).await.map_err(Failed::not_connected)?;
    let called = destination::resolve(target, &packetd).await?;
    drop(packetd);
    let asked = Asked { server, from, called };
    let ended = if plain {
        let called = asked.called.clone();
        let input = tokio::io::BufReader::new(tokio::io::stdin());
        let (mut out, mut said) = (std::io::stdout(), std::io::stderr());
        let idle = args.idle.map(|seconds| Duration::from_secs(seconds.get()));
        plain::run(Call::place(asked), &called, input, &mut out, &mut said, idle).await
    } else {
        terminal::run(asked, Files::new(TimeZone::system())).await
    };
    ended.map_err(|why| Failed::not_connected(why.to_string()))
}

fn main() -> ExitCode {
    let args = Args::parse();
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(why) => {
            eprintln!("call: {why}");
            return ExitCode::from(NOT_CONNECTED);
        }
    };
    let ended = runtime.block_on(run(args));
    runtime.shutdown_background();
    match ended {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(NOT_CONNECTED),
        Err(Failed { status, why }) => {
            eprintln!("call: {why}");
            ExitCode::from(status)
        }
    }
}

#[cfg(test)]
mod tests;
