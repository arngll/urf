// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use urf::config::Command;
use urf::config::Invocation;
use urf::config::summary::summary;
use urf::identity;

fn add_sysop(
    sc: &urf::config::Config,
    operator: &urf::types::station::Callsign,
) -> anyhow::Result<()> {
    let path = urf::store::db_path(&sc.storage.sqlite_data_dir, "identity.db")?;
    let password = ask_password(&format!("password for {operator}: "))?;
    let store = identity::store::Handle::open(&path)?;
    identity::add_sysop(&store, &mut rand::rng(), &sc.station.password_hash, operator, &password)?;
    eprintln!("{operator} holds the sysop role in {}", path.display());
    eprintln!("PASSWORD at the node prompt proves it.");
    Ok(())
}

fn ask_password(prompt: &str) -> anyhow::Result<String> {
    use std::io::{BufRead, IsTerminal};
    let stdin = std::io::stdin();
    // When the password is piped in, there is no echo to turn off and no
    // need for a prompt.
    if !stdin.is_terminal() {
        let mut line = String::new();
        stdin.lock().read_line(&mut line)?;
        return Ok(line.trim_end_matches(['\r', '\n']).to_string());
    }
    Ok(rpassword::prompt_password(prompt)?)
}

fn administer(args: Vec<String>) -> anyhow::Result<()> {
    let invocation = Invocation::parse(args, "station.kdl")?;
    anyhow::ensure!(invocation.port_file.is_none(), "--port-file is stationd's");
    let sc = invocation.load()?;
    match &invocation.command {
        Command::AddSysop(operator) => add_sysop(&sc, operator),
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
