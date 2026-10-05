// SPDX-License-Identifier: ISC

//! Entry point for the usrv session daemon.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md)

use anyhow::Context as _;

use sessiond::config::schema::Owner;
use sessiond::config::summary::summary;
use sessiond::config::{Command, Invocation};
use sessiond::types::station;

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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Parse config before telemetry so config-file settings take effect.
    // Errors go to stderr via anyhow — no logger needed yet.
    let invocation = Invocation::parse(std::env::args().skip(1), "usrv.kdl", Owner::Daemon)?;

    let signals = match invocation.command {
        Command::Run => {
            sessiond::shutdown::Signals::register().context("Failed to install signal handlers")?
        }
        Command::Check => return check(&invocation),
        Command::AddSysop(_) => anyhow::bail!("--add-sysop is noded's: noded --add-sysop CALL"),
    };
    let sc = invocation.load()?;
    let sc: &station::Config = &sc;

    let _telemetry = sessiond::telemetry::init("usrv", &sc.telemetry)?;

    let my_id = sc.station.id.clone();

    log::info!("usrv daemon starting");
    log::info!("Station: {my_id}");

    let cancel = tokio_util::sync::CancellationToken::new();
    if let Some(sessions) = &sc.sessions {
        let identities =
            sessiond::identity::store::Handle::open(&sessiond::store::db_path(sc, "identity.db")?)?;
        let identity = sessiond::identity::Local::new(identities);
        let auth = sessiond::apps::auth::AuthService::new(sessiond::apps::auth::Config::from(sc), identity);
        sessiond::apps::terminals::serve(
            sessiond::apps::terminals::Service::new(auth),
            &sessions.address,
            cancel.child_token(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("cannot serve sessions on {}: {e}", sessions.address))?;
    }

    // ── Main loop: shutdown coordination only ───────────────────────

    log::info!("usrv daemon up: {my_id} — {}", engine_state(sc));
    signals.received().await;
    log::info!("Shutdown signal received");
    cancel.cancel();

    log::info!("Shutdown complete.");
    Ok(())
}
