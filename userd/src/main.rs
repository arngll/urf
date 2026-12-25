// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use urf::service::Service;
use urf::types::station;
use urf::types::time::Clock;
use userd::command::{self, Command};
use userd::config::Config;
use userd::store::Stores;

fn add_sysop(operator: &station::Callsign, path: &str) -> anyhow::Result<()> {
    let station = urf::config::load(std::path::Path::new(path))?;
    let stanza = urf::service::stanza("userd", &station.userd_stanza())?;
    let config = Config::parse(&stanza)?;
    let password = ask_password(&format!("password for {operator}: "))?;
    let written = command::add_sysop(&config, &mut rand::rng(), operator, &password)?;
    eprintln!("{operator} holds the sysop role in {}", written.display());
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

async fn serve() -> anyhow::Result<()> {
    let service = Service::started("userd").await.context(
        "userd is a service that stationd starts; \"userd add-sysop CALL\" gives a station its sysop",
    )?;
    let Config { storage, password_hash } =
        Config::parse(&service.stanza).context("the userd stanza")?;
    let stores = Stores::open(&storage)
        .with_context(|| format!("cannot open the stores in {}", storage.display()))?;
    log::info!("userd is up; its stores are in {}", storage.display());
    service.serve(userd::router(stores, password_hash, Clock::system())).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Command::parse(std::env::args().skip(1))? {
        Command::Serve => serve().await,
        Command::AddSysop { operator, config } => add_sysop(&operator, &config),
    }
}
