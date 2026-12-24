// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use urf::config::Command;
use urf::config::Invocation;
use urf::config::summary::summary;

fn administer(args: Vec<String>) -> anyhow::Result<()> {
    let invocation = Invocation::parse(args, "station.kdl")?;
    anyhow::ensure!(invocation.port_file.is_none(), "--port-file is stationd's");
    let sc = invocation.load()?;
    match &invocation.command {
        Command::Check => {
            for line in summary(&sc) {
                println!("{line}");
            }
            Ok(())
        }
        Command::Run => anyhow::bail!("ubbnode runs one session, as stationd starts it"),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg.starts_with('-')) {
        return administer(args);
    }
    let mode = ubbnode::program::Mode::parse(&args)?;
    let caller = ubbnode::program::Caller::from_environment()
        .context("ubbnode runs one session, as stationd starts it")?;
    ubbnode::program::run(mode, caller).await
}
