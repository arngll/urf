// SPDX-License-Identifier: ISC

//! Entry point for the sessiond session daemon.
//!
//! Design: [session-daemon](/docs/sessiond/design/session-daemon.md)

mod sync;
mod telnet;
mod terminals;

use anyhow::Context as _;

use urf::config::schema::Owner;
use urf::config::summary::summary;
use urf::config::{Command, Invocation};
use urf::types::station;

fn engine_state(sc: &station::Config) -> String {
    match &sc.tnc {
        Some(engine) => format!("engine at {}", engine.address),
        None => "protocol engine not attached".to_owned(),
    }
}

fn check(invocation: &Invocation) -> anyhow::Result<()> {
    for line in summary(&*invocation.load()?) {
        println!("{line}");
    }
    Ok(())
}

async fn serve_sessions(
    sc: &station::Config,
    sessions: &urf::types::config::SessionsConfig,
    stop: tokio_util::sync::CancellationToken,
) -> anyhow::Result<()> {
    let identities = urf::identity::store::Handle::open(&urf::store::db_path(sc, "identity.db")?)?;
    let identity = urf::identity::Local::new(identities);
    let auth = urf::auth::AuthService::new(urf::auth::Config::from(sc), identity);
    terminals::serve(terminals::Service::new(auth), &sessions.address, stop)
        .await
        .map_err(|e| anyhow::anyhow!("cannot serve sessions on {}: {e}", sessions.address))?;
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Parse config before telemetry so config-file settings take effect.
    // Errors go to stderr via anyhow — no logger needed yet.
    let invocation = Invocation::parse(std::env::args().skip(1), "sessiond.kdl", Owner::Daemon)?;

    let signals = match invocation.command {
        Command::Run => {
            urf::shutdown::Signals::register().context("Failed to install signal handlers")?
        }
        Command::Check => return check(&invocation),
        Command::AddSysop(_) => anyhow::bail!("--add-sysop is ubbnode's: ubbnode --add-sysop CALL"),
    };
    let sc = invocation.load()?;
    let sc: &station::Config = &sc;

    let _telemetry = urf::telemetry::init("sessiond", &sc.telemetry)?;

    let my_id = sc.station.id;

    log::info!("sessiond daemon starting");
    log::info!("Station: {my_id}");

    let cancel = tokio_util::sync::CancellationToken::new();
    if let Some(sessions) = &sc.sessions {
        serve_sessions(sc, sessions, cancel.child_token()).await?;
    }

    // ── Main loop: shutdown coordination only ───────────────────────

    log::info!("sessiond daemon up: {my_id} — {}", engine_state(sc));
    signals.received().await;
    log::info!("Shutdown signal received");
    cancel.cancel();

    log::info!("Shutdown complete.");
    Ok(())
}
