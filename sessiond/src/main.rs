// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Entry point for the usrv session daemon.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md)
//!
//! Phase 2 of the session-daemon split: usrv is the daemon skeleton —
//! configuration, telemetry, the protocol-engine interface (still
//! [`Unattached`](usrv::core::transport::Unattached)), the TNC
//! emulators, and signal handling.  It opens no stores and serves no
//! listeners; the application binary, noded, serves the station.
//! The daemon grows the identity store (phase 3), the listeners and
//! per-service attachment (phase 4), and the ukza gRPC client
//! (phase 5).

use std::sync::Arc;

use usrv::config::parse_kdl_station_config;
use usrv::core::transport::Unattached;
use usrv::types::config::{BeaconConfig, LocationConfig, SecurityConfig};
use usrv::types::station;

/// Error when the daemon's config carries application sections.
///
/// Every section a binary does not consume is a configuration error,
/// not a warning: silently ignoring it would leave the operator
/// believing a service is running.
fn reject_application_sections(sc: &station::Config, config_path: &str) -> anyhow::Result<()> {
    // Spawn services (including legacy `application` blocks that
    // decompose into them) are consumed by nobody in phase 2; they
    // attach to the daemon in phase 4.
    if let Some(svc) = &sc.services
        && !svc.spawn.is_empty()
    {
        anyhow::bail!(
            "'{config_path}' configures spawn services; nothing consumes \
             them in phase 2 of the session-daemon split (they attach to \
             the daemon in phase 4)"
        );
    }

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
        if svc.chat.is_some() {
            foreign.push("chat");
        }
        if svc.mail.is_some() {
            foreign.push("mail services");
        }
    }
    if sc.mail.is_some() {
        foreign.push("mail");
    }
    if sc.relay.is_some() {
        foreign.push("relay");
    }
    if sc.mqtt.is_some() {
        foreign.push("mqtt");
    }
    if sc.isp.enabled {
        foreign.push("isp");
    }
    if sc.aprs.id.is_some() {
        foreign.push("aprs");
    }
    if sc.upnp.enabled {
        foreign.push("upnp");
    }
    if sc.tls.cert_path.is_some() || sc.tls.key_path.is_some() || sc.tls.auto_cert {
        foreign.push("tls");
    }
    if sc.security != SecurityConfig::default() {
        foreign.push("security");
    }
    if sc.beacons != BeaconConfig::default() {
        foreign.push("beacons");
    }
    if sc.location != LocationConfig::default() {
        foreign.push("location");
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
    let config_path = std::env::args().nth(1).unwrap_or_else(|| "usrv.kdl".to_string());
    let config_content = std::fs::read_to_string(&config_path)
        .map_err(|e| anyhow::anyhow!("Failed to read config file '{config_path}': {e}"))?;
    let sc: &'static station::Config = Box::leak(
        parse_kdl_station_config(&config_content)
            .map_err(|e| anyhow::anyhow!("Failed to parse config: {e}"))?
            .finalize(std::path::Path::new(&config_path)),
    );

    reject_application_sections(sc, &config_path)?;

    let _telemetry = usrv::telemetry::init(&sc.telemetry)?;

    let my_id = sc
        .identity
        .node_id
        .clone()
        .ok_or_else(|| anyhow::anyhow!("identity.node_id is not set in the configuration"))?;

    log::info!("usrv daemon starting");
    log::info!("Station: {my_id} ({})", sc.identity.node_alias);

    // The protocol-engine interface.  Unattached until the ukza gRPC
    // client exists (phase 5).
    let connector: Arc<dyn usrv::core::transport::Connector> = Arc::new(Unattached);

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
        log::info!("usrv daemon up: {my_id} — protocol engine not attached");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        log::info!("usrv daemon up: {my_id} — protocol engine not attached");
        tokio::signal::ctrl_c().await.ok();
    }
    log::info!("Shutdown signal received");

    log::info!("Shutdown complete.");
    Ok(())
}
