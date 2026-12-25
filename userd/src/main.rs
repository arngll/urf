// SPDX-License-Identifier: ISC

use std::path::Path;

use anyhow::Context as _;

use urf::service::Service;
use urf::station;
use urf::time::Clock;
use userd::command::{self, Command};
use userd::config::Config;
use userd::identity::totp::Secret;
use userd::store::Stores;

fn config_of(station: &urf::config::Config) -> anyhow::Result<Config> {
    let stanza = urf::service::stanza("userd", &station.userd_stanza())?;
    Ok(Config::parse(&stanza)?)
}

fn add_sysop(operator: &station::Callsign, path: &str) -> anyhow::Result<()> {
    let station = urf::config::load(Path::new(path))?;
    let config = config_of(&station)?;
    let password = ask_password(&format!("password for {operator}: "))?;
    let written = command::add_sysop(&config, &mut rand::rng(), operator, &password)?;
    eprintln!("{operator} holds the sysop role in {}", written.display());
    eprintln!("PASSWORD at the node prompt proves it.");
    Ok(())
}

fn set_totp(operator: &station::Callsign, path: &str) -> anyhow::Result<()> {
    let station = urf::config::load(Path::new(path))?;
    let config = config_of(&station)?;
    let secret = Secret::random(&mut rand::rng());
    let written = command::set_totp(&config, operator, &secret)?;
    print!("{}", command::enrollment(&station.station.id, operator, &secret));
    eprintln!("{operator} has a new TOTP secret in {}", written.display());
    eprintln!("PASSWORD at the node prompt asks for a code from it.");
    Ok(())
}

fn remove_totp(operator: &station::Callsign, path: &str) -> anyhow::Result<()> {
    let station = urf::config::load(Path::new(path))?;
    let config = config_of(&station)?;
    let written = command::remove_totp(&config, operator)?;
    eprintln!("{operator} has no TOTP secret in {}", written.display());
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
        Command::SetTotp { operator, config } => set_totp(&operator, &config),
        Command::RemoveTotp { operator, config } => remove_totp(&operator, &config),
    }
}
