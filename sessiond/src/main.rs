// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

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

use usrv::config::Invocation;
use usrv::config::summary::summary;
use usrv::core::transport::Unattached;
use usrv::types::station;

fn engine_state(sc: &station::Config) -> String {
    match &sc.tnc {
        Some(engine) => format!("engine at {}", engine.address),
        None => "protocol engine not attached".to_owned(),
    }
}

/// Error when the daemon's config has application sections.
///
/// Every section a binary does not consume is a configuration error,
/// not a warning: silently ignoring it would leave the operator
/// believing a service is running.
fn reject_application_sections(sc: &station::Config, config_path: &str) -> anyhow::Result<()> {
    let mut foreign: Vec<&str> = Vec::new();
    if let Some(svc) = &sc.services {
        if svc.telnet.is_some() {
            foreign.push("telnet");
        }
        if svc.ssh.is_some() {
            foreign.push("ssh");
        }
        if svc.http.is_some() {
            foreign.push("http");
        }
        if svc.finger.is_some() {
            foreign.push("finger");
        }
        if svc.node.is_some() {
            foreign.push("node");
        }
        if svc.aprs.is_some() {
            foreign.push("aprs");
        }
        if svc.upnp.is_some() {
            foreign.push("upnp");
        }
        if svc.mqtt.is_some() {
            foreign.push("mqtt");
        }
        if svc.chat.is_some() {
            foreign.push("chat");
        }
        if svc.mail.is_some() {
            foreign.push("mail");
        }
        if !svc.spawn.is_empty() {
            foreign.push("spawn services");
        }
        if svc.relay.is_some() {
            foreign.push("relay");
        }
    }
    if sc.isp.enabled {
        foreign.push("isp");
    }
    if sc.station.tls.cert_path.is_some()
        || sc.station.tls.key_path.is_some()
        || sc.station.tls.auto_cert
    {
        foreign.push("tls");
    }
    if sc.station.srp_enable_bbs {
        foreign.push("station srp_enable_bbs");
    }
    if !sc.station.ctext.is_empty() || !sc.station.info.is_empty() || !sc.station.locator.is_empty()
    {
        foreign.push("station ctext, info and locator");
    }
    if foreign.is_empty() {
        Ok(())
    } else {
        anyhow::bail!(
            "'{config_path}' configures application sections ({}); \
             these belong in the application's config (noded.kdl)",
            foreign.join(", ")
        )
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Parse config before telemetry so config-file settings take effect.
    // Errors go to stderr via anyhow — no logger needed yet.
    let invocation = Invocation::parse(std::env::args().skip(1), "usrv.kdl");
    let sc: &'static station::Config = Box::leak(invocation.load()?);

    reject_application_sections(sc, &invocation.config_path)?;
    if invocation.check {
        for line in summary(sc) {
            println!("{line}");
        }
        return Ok(());
    }

    let _telemetry = usrv::telemetry::init(&sc.telemetry)?;

    let my_id = sc
        .station
        .callsign
        .clone()
        .ok_or_else(|| anyhow::anyhow!("identity.node_id is not set in the configuration"))?;

    log::info!("usrv daemon starting");
    log::info!("Station: {my_id}");

    let cancel = tokio_util::sync::CancellationToken::new();
    let identity_db = if sc.storage.sqlite_data_dir == ":memory:" {
        std::path::PathBuf::from(":memory:")
    } else {
        std::fs::create_dir_all(&sc.storage.sqlite_data_dir)?;
        std::path::Path::new(&sc.storage.sqlite_data_dir).join("identity.db")
    };
    let identities = usrv::identity::store::Handle::open(&identity_db)?;
    let sysop = usrv::identity::local::Sysop::new(my_id.clone(), &sc.station.sysop_password);
    if sysop.is_none() {
        log::warn!("no sysop password: nobody is sysop");
    }
    let local = Arc::new(usrv::identity::Local::new(identities, sysop));
    let socket = match &sc.daemon {
        Some(daemon) => daemon.address.clone(),
        None => std::path::Path::new(&sc.storage.sqlite_data_dir).join("usrv.sock"),
    };
    let listener = usrv::identity::server::Listener::bind(socket)
        .map_err(|e| anyhow::anyhow!("binding the identity socket: {e}"))?;
    log::info!("Identity: {}", listener.path().display());
    let identity_task = tokio::spawn(listener.serve(local, cancel.child_token()));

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
                usrv::core::engine::Listeners::none(),
                monitor_tx,
                datagram_tx,
            );
            log::info!("Protocol engine: {}", engine.address);
            Arc::new(attached)
        }
        None => Arc::new(Unattached),
    };

    for tnc_config in &sc.tnc_emu {
        let cfg = usrv::apps::tnc_emu::server::Config::from(tnc_config);
        match usrv::apps::tnc_emu::server::start_tnc_emulator(cfg, connector.clone(), my_id.clone())
        {
            Ok(()) if tnc_config.enabled => {
                log::info!(
                    "TNC emulator started: mode={}, pty={}",
                    tnc_config.mode,
                    tnc_config.pty_path
                );
            }
            Ok(()) => {}
            Err(e) => log::error!("TNC emulator failed to start: {e}"),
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
    if let Err(e) = identity_task.await {
        log::warn!("identity interface: {e}");
    }

    log::info!("Shutdown complete.");
    Ok(())
}
