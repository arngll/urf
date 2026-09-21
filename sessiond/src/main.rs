// SPDX-License-Identifier: MIT

//! Entry point for the usrv session daemon.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md)
//!
//! Phase 2 of the session-daemon split: usrv is the daemon skeleton —
//! configuration, telemetry, the protocol-engine interface, the TNC
//! emulators, and signal handling.  It opens no stores and serves no
//! listeners; the application binary, noded, serves the station and
//! holds the listening attachment to the protocol engine.  The daemon
//! grows the identity store (phase 3) and the listeners and
//! per-service attachment (phase 4).

use std::sync::Arc;

use usrv::config::schema::Owner;
use usrv::config::summary::summary;
use usrv::config::{Command, Invocation};
use usrv::core::transport::Unattached;
use usrv::types::station;

fn engine_state(sc: &station::Config) -> String {
    match &sc.tnc {
        Some(engine) => format!("engine at {}", engine.address),
        None => "protocol engine not attached".to_owned(),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Parse config before telemetry so config-file settings take effect.
    // Errors go to stderr via anyhow — no logger needed yet.
    let invocation = Invocation::parse(std::env::args().skip(1), "usrv.kdl", Owner::Daemon)?;
    let sc: &'static station::Config = Box::leak(invocation.load()?);

    match invocation.command {
        Command::Run => {}
        Command::Check => {
            for line in summary(sc) {
                println!("{line}");
            }
            return Ok(());
        }
        Command::AddSysop(_) => anyhow::bail!("--add-sysop is noded's: noded --add-sysop CALL"),
    }

    let _telemetry = usrv::telemetry::init("usrv", &sc.telemetry)?;

    let my_id = sc
        .station
        .id
        .clone()
        .ok_or_else(|| anyhow::anyhow!("identity.node_id is not set in the configuration"))?;

    log::info!("usrv daemon starting");
    log::info!("Station: {my_id}");

    let cancel = tokio_util::sync::CancellationToken::new();
    if let Some(sessions) = &sc.sessions {
        let identities =
            usrv::identity::store::Handle::open(&usrv::store::db_path(sc, "identity.db")?)?;
        let identity = Arc::new(usrv::identity::Local::new(identities)?);
        let auth = usrv::apps::auth::AuthService::new(usrv::apps::auth::Config::from(sc), identity);
        usrv::apps::terminals::serve(
            usrv::apps::terminals::Service::new(auth),
            &sessions.address,
            cancel.child_token(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("cannot serve sessions on {}: {e}", sessions.address))?;
    }

    // The protocol-engine interface.  Until phase 4 moves the
    // listeners here, noded answers callers and the daemon's
    // attachment only dials out: two attachments listening would
    // answer the same callers twice (usrv-h6i.6.9).
    let (monitor_tx, _) =
        tokio::sync::broadcast::channel(usrv::core::monitor::MONITOR_BROADCAST_CAPACITY);
    let (datagram_tx, _) =
        tokio::sync::broadcast::channel(usrv::core::transport::DATAGRAM_BROADCAST_CAPACITY);
    let connector: Arc<dyn usrv::core::transport::Connector> = match &sc.tnc {
        Some(engine) => {
            let attached = usrv::core::engine::Attached::attach(
                &engine.address,
                usrv::core::engine::Listeners::default(),
                monitor_tx,
                datagram_tx,
            );
            log::info!("Protocol engine: {}", engine.address);
            Arc::new(attached)
        }
        None => Arc::new(Unattached),
    };

    for tnc in &sc.tnc_emu {
        if let Err(e) = usrv::apps::tnc_emu::server::start_tnc_emulator(tnc, connector.clone()) {
            log::error!("TNC emulator failed to start: {e}");
        }
    }

    // ── Main loop: shutdown coordination only ───────────────────────

    // SIGTERM is how service managers stop a daemon; both it and
    // Ctrl-C must reach the graceful path so telemetry flushes.  The
    // handler is installed before the "up" line so anything that
    // waits for that line may signal immediately.
    #[cfg(unix)]
    {
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .map_err(|e| anyhow::anyhow!("Failed to install SIGTERM handler: {e}"))?;
        log::info!("usrv daemon up: {my_id} — {}", engine_state(sc));
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        log::info!("usrv daemon up: {my_id} — {}", engine_state(sc));
        tokio::signal::ctrl_c().await.ok();
    }
    log::info!("Shutdown signal received");
    cancel.cancel();

    log::info!("Shutdown complete.");
    Ok(())
}
