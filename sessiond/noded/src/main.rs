// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Entry point for noded, the node/BBS/mail application.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md)
//!
//! Phase 2 of the session-daemon split: noded serves the whole
//! station application — the stores, the mail/web/info servers
//! (including the web terminal), the chat/forward/APRS service
//! tasks, and the telnet and SSH listeners with their login flows
//! (until phase 4 moves those to the usrv daemon; the web terminal
//! stays here and creates its sessions through the daemon from then
//! on).  Sets up tracing, parses the KDL configuration,
//! opens the stores, wires the session subsystems, and starts every
//! configured server.  All subsystem logic lives in its owning task —
//! main.rs is pure construction and wiring.
//!
//! The station attaches to the protocol engine when the operator
//! names one — [`Attached`](usrv::core::engine::Attached) speaks the
//! session interface to ukza — and boots with
//! [`Unattached`](usrv::core::transport::Unattached) when they do
//! not, so telnet, SSH, HTTP, mail exchange, and chat are fully
//! functional either way while radio connects are refused honestly.

use std::sync::Arc;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use usrv::apps::auth;
use usrv::apps::http;
use usrv::apps::ssh;
use usrv::apps::telnet;
use usrv::apps::tls;
use usrv::config::parse_kdl_station_config;
use usrv::core::services::{chat, mail_timer};
use usrv::core::transport::Unattached;
use usrv::types::station;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Parse config before telemetry so config-file settings take effect.
    // Errors go to stderr via anyhow — no logger needed yet.
    let config_path = std::env::args().nth(1).unwrap_or_else(|| "noded.kdl".to_string());
    let config_content = std::fs::read_to_string(&config_path)
        .map_err(|e| anyhow::anyhow!("Failed to read config file '{config_path}': {e}"))?;
    let sc: &'static station::Config = Box::leak(
        parse_kdl_station_config(&config_content)
            .map_err(|e| anyhow::anyhow!("Failed to parse config: {e}"))?
            .finalize(std::path::Path::new(&config_path)),
    );

    // The TNC emulators belong to the usrv daemon.
    if !sc.tnc_emu.is_empty() {
        anyhow::bail!(
            "'{config_path}' configures tnc_emu_port; the TNC emulators \
             belong in the usrv daemon's config (usrv.kdl)"
        );
    }

    let _telemetry = usrv::telemetry::init(&sc.telemetry)?;

    let my_id = sc
        .identity
        .node_id
        .clone()
        .ok_or_else(|| anyhow::anyhow!("identity.node_id is not set in the configuration"))?;
    let my_alias: String =
        sc.identity.node_alias.trim().chars().filter(|c| c.is_ascii()).take(6).collect();
    let node_id_str = my_id.to_string();

    log::info!("noded starting");
    log::info!("Station: {node_id_str} ({})", sc.identity.node_alias);

    let (profiles, wp, hadr, mheard, messages) = usrv::store::open_stores(sc)?;
    let sessions = usrv::core::sessions::Sessions::new();
    let cancel = CancellationToken::new();

    // Which service answers at which callsign.  A conflict here is a
    // configuration error: the station cannot know who was called.
    // Read before the engine is attached, because it is what says
    // where the station answers.
    let destinations =
        usrv::core::session::Destinations::from_config(sc).map_err(|e| anyhow::anyhow!("{e}"))?;
    for (reaching, alias, quality) in destinations.advertised() {
        log::info!("Advertising {alias} as reaching {reaching} at quality {quality}");
    }

    // Monitor broadcast channel — created here, cloned to all consumers.
    let (monitor_tx, _) =
        tokio::sync::broadcast::channel(usrv::core::monitor::MONITOR_BROADCAST_CAPACITY);
    let (datagram_tx, _) =
        tokio::sync::broadcast::channel(usrv::core::transport::DATAGRAM_BROADCAST_CAPACITY);

    // The protocol-engine interface: attached where the operator says
    // the engine is, and honestly unattached when they name none.
    let connector: Arc<dyn usrv::core::transport::Connector> = match &sc.engine {
        Some(engine) => {
            let listeners = usrv::core::engine::Listeners::new(
                &my_id,
                sc.identity.netrom_id.as_ref(),
                &destinations,
            );
            let attached = usrv::core::engine::Attached::attach(
                &engine.address,
                listeners,
                monitor_tx.clone(),
                datagram_tx.clone(),
            );
            log::info!("Protocol engine: {}", engine.address);
            Arc::new(attached)
        }
        None => Arc::new(Unattached),
    };

    // Monitor log ring buffer + subscriber task.
    let monitor_log: usrv::core::monitor::MonitorLog =
        Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    usrv::core::monitor::spawn_monitor_log(
        &monitor_log,
        &monitor_tx,
        usrv::core::monitor::MONITOR_LOG_CAPACITY,
        cancel.child_token(),
    );
    usrv::core::monitor::spawn_mheard_updater(&monitor_tx, mheard.clone(), cancel.child_token());

    // Authentication: seed sysop SRP credentials, then build the service.
    let auth_config = auth::Config::from(sc);
    if let Err(e) = auth::seed_sysop_credentials(&auth_config, &profiles, jiff::Timestamp::now()) {
        log::warn!("failed to seed sysop credentials: {e}");
    }
    let auth = auth::AuthService::new(auth_config, profiles.clone());

    // Resolve TLS configuration.
    let tls_state = tls::resolve_tls_config(
        &sc.tls.cert_path,
        &sc.tls.key_path,
        sc.tls.auto_cert,
        &node_id_str,
    )
    .map_err(|e| anyhow::anyhow!("TLS configuration error: {e}"))?;
    if tls_state.is_some() {
        log::info!("TLS enabled for all internet-facing servers");
    }

    // Chat engine task.
    let chat_config = usrv::chat::Config::from_station_config(sc, &my_id);
    let chat_handle = if chat_config.enabled {
        Some(chat::spawn_chat_task(chat_config, connector.clone(), cancel.child_token()))
    } else {
        None
    };

    // Forward engine task — spawned before the Maker so its handle is
    // available to SMTP, NNTP, the ISP gateway, and session modes.
    let fwd_remotes = sc.mail.as_ref().map_or_else(Vec::new, |m| m.forward_remotes.clone());
    let forward_engine = usrv::mail::ForwardEngine::new(fwd_remotes, node_id_str.clone());
    let hk_config = usrv::mail::HousekeepingConfig::from_station_config(sc);
    let maint_interval = sc.mail.as_ref().and_then(|m| m.maint_interval);
    let forward_handle = usrv::apps::forward::task::spawn_forward_task(
        forward_engine,
        hk_config.unwrap_or_default(),
        messages.clone(),
        profiles.clone(),
        wp.clone(),
        maint_interval,
        connector.clone(),
        my_id.clone(),
        cancel.child_token(),
    );

    // APRS engine task, with the optional APRS-IS uplink.
    let aprs_handle = usrv::aprs::engine::Engine::from_station_config(sc).map(|engine| {
        let is_config =
            (!sc.aprs.is_host.is_empty()).then(|| usrv::apps::aprs_is::IsClientConfig {
                host: sc.aprs.is_host.clone(),
                port: sc.aprs.is_port,
                call: sc.aprs.id.as_ref().map_or_else(String::new, |id| id.to_string()),
                passcode: sc.aprs.is_passcode,
                filter: sc.aprs.is_filter.clone(),
            });
        let (aprs_is_tx, is_rx) = if is_config.is_some() {
            let (tx, rx) = mpsc::channel(64);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let handle = usrv::core::services::aprs::spawn(
            engine,
            connector.clone(),
            aprs_is_tx,
            datagram_tx.subscribe(),
            cancel.child_token(),
        );
        if let (Some(cfg), Some(rx)) = (is_config, is_rx) {
            log::info!("APRS-IS: client connecting to {}:{}", cfg.host, cfg.port);
            usrv::apps::aprs_is::spawn_is_client(cfg, handle.clone(), rx, cancel.child_token());
        }
        handle
    });

    // The shared session wiring: the Maker (machinery modes) and the
    // application mode registry — every server that runs sessions
    // shares them.
    let started_at = jiff::Timestamp::now();
    let station = usrv::apps::session::mode::StationView {
        my_id: my_id.clone(),
        my_alias: my_alias.clone(),
        config: sc,
        monitor_log: monitor_log.clone(),
        started_at,
    };
    let engine = usrv::apps::session::mode::EngineHandles {
        connector: connector.clone(),
        sessions: sessions.clone(),
        monitor_tx: monitor_tx.clone(),
    };
    let stores = usrv::apps::StoreHandles {
        messages: messages.clone(),
        profiles: profiles.clone(),
        wp: wp.clone(),
        hadr: hadr.clone(),
        mheard: mheard.clone(),
    };
    let services = usrv::apps::ServiceHandles {
        forward: Some(forward_handle.clone()),
        chat: chat_handle.clone(),
        aprs: aprs_handle.clone(),
        bbs_config: usrv::mail::BbsConfig::from_station_config(sc),
    };
    let maker = usrv::apps::session::mode::Maker::with_mail(
        station.clone(),
        engine.clone(),
        usrv::apps::session::mode::MailHandles {
            messages: messages.clone(),
            profiles: profiles.clone(),
            forward: forward_handle.clone(),
        },
    );
    let app_modes: Arc<usrv::apps::session::mode::AppModes<usrv::apps::tty::TtyIo>> =
        Arc::new(usrv::apps::app_modes(&station, &engine, &stores, &services));

    // The router that hands each incoming session to its service.
    connector.listen(Arc::new(usrv::apps::session_router::ServiceRouter::new(
        destinations,
        maker.clone(),
        app_modes.clone(),
        sessions.clone(),
        auth.ctext().to_owned(),
        my_id.clone(),
    )));

    // ---- Servers ----

    let mut server_handles: Vec<tokio::task::JoinHandle<()>> = Vec::new();

    /// Spawn a fallible server and log the outcome.
    macro_rules! spawn_server {
        ($name:expr, $fut:expr) => {
            match $fut.await {
                Ok(h) => {
                    log::info!("{} started", $name);
                    server_handles.push(h);
                }
                Err(e) => log::error!("{} failed to start: {e}", $name),
            }
        };
    }

    // A config that names no services gets the station defaults
    // (telnet, SSH, HTTP).
    let svc = sc
        .services
        .clone()
        .unwrap_or_else(usrv::types::config::services::ServicesConfig::station_defaults);

    if let Some(ref http_cfg) = svc.http {
        let addr = http_cfg.tcp[0].addr;
        let metrics = std::sync::Arc::new(http::metrics::Metrics::new());
        let cfg = http::Config { addr };
        spawn_server!(
            format!("HTTP server on {addr}"),
            http::start_http_server(
                cfg,
                http::HttpState {
                    station: station.clone(),
                    engine: engine.clone(),
                    stores: stores.clone(),
                    services: services.clone(),
                    node_id_str: node_id_str.clone(),
                    maker: maker.clone(),
                    app_modes: app_modes.clone(),
                    auth: auth.clone(),
                },
                metrics,
                cancel.clone(),
                tls_state.clone()
            )
        );
    }
    if let Some(ref telnet_cfg) = svc.telnet {
        let addr = telnet_cfg.tcp[0].addr;
        let cfg = telnet::Config {
            addr,
            auth: auth.clone(),
            tls: tls_state.clone(),
            initial: Default::default(),
        };
        spawn_server!(
            format!("Telnet server on {addr}"),
            telnet::start_telnet_server(
                cfg,
                sessions.clone(),
                my_id.clone(),
                maker.clone(),
                app_modes.clone(),
                cancel.clone()
            )
        );
    }
    if let Some(ref ssh_cfg) = svc.ssh {
        let addr = ssh_cfg.tcp[0].addr;
        // The host key must survive restarts or every client sees a
        // changed-identity warning.  Explicit config wins; otherwise
        // it lives with the rest of the durable state.  `:memory:`
        // storage keeps the generated-per-boot key.
        let host_key_path = ssh_cfg.host_key.clone().or_else(|| {
            (sc.storage.sqlite_data_dir != ":memory:")
                .then(|| format!("{}/ssh_host_key", sc.storage.sqlite_data_dir))
        });
        let cfg = ssh::Config { addr, host_key_path, ..ssh::Config::new(auth.clone()) };
        spawn_server!(
            format!("SSH server on {addr}"),
            ssh::start_ssh_server(
                cfg,
                sessions.clone(),
                my_id.clone(),
                maker.clone(),
                app_modes.clone(),
                messages.clone(),
                cancel.clone()
            )
        );
    }
    if let Some(smtp_cfg) = svc.mail.as_ref().and_then(|m| m.smtp.as_ref()) {
        let addr = smtp_cfg.tcp[0].addr;
        spawn_server!(
            format!("SMTP server on {addr}"),
            usrv::apps::smtp::start_smtp_server(
                addr,
                auth.clone(),
                my_id.clone(),
                Some(forward_handle.clone()),
                cancel.clone(),
                tls_state.clone()
            )
        );
    }
    if let Some(pop3_cfg) = svc.mail.as_ref().and_then(|m| m.pop3.as_ref()) {
        let addr = pop3_cfg.tcp[0].addr;
        spawn_server!(
            format!("POP3 server on {addr}"),
            usrv::apps::pop3::start_pop3_server(
                addr,
                auth.clone(),
                my_id.clone(),
                messages.clone(),
                cancel.clone(),
                tls_state.clone()
            )
        );
    }
    if let Some(nntp_cfg) = svc.mail.as_ref().and_then(|m| m.nntp.as_ref()) {
        let addr = nntp_cfg.tcp[0].addr;
        spawn_server!(
            format!("NNTP server on {addr}"),
            usrv::apps::nntp::server::start_nntp_server(
                addr,
                auth.clone(),
                my_id.clone(),
                messages.clone(),
                Some(forward_handle.clone()),
                cancel.clone(),
                tls_state.clone()
            )
        );
    }
    if let Some(imap_cfg) = svc.mail.as_ref().and_then(|m| m.imap.as_ref()) {
        let addr = imap_cfg.tcp[0].addr;
        spawn_server!(
            format!("IMAP server on {addr}"),
            usrv::apps::imap::server::start_imap_server(
                addr,
                auth.clone(),
                my_id.clone(),
                messages.clone(),
                cancel.clone(),
                tls_state.clone()
            )
        );
    }
    if let Some(ftp_cfg) = svc.mail.as_ref().and_then(|m| m.ftp.as_ref()) {
        let addr = ftp_cfg.tcp[0].addr;
        match usrv::apps::ftp::start_ftp_server(
            addr,
            ftp_cfg.passive_ports,
            auth.clone(),
            my_id.clone(),
            messages.clone(),
            cancel.clone(),
        ) {
            Ok(h) => {
                log::info!("FTP server on {addr} started");
                server_handles.push(h);
            }
            Err(e) => log::error!("FTP server on {addr} failed to start: {e}"),
        }
    }
    if let Some(ref finger_cfg) = svc.finger {
        let addr = finger_cfg.tcp[0].addr;
        let finger_state = usrv::apps::finger::FingerState {
            node_id: my_id.clone(),
            sessions: sessions.view(),
            profiles: profiles.clone(),
        };
        spawn_server!(
            format!("Finger server on {addr}"),
            usrv::apps::finger::start_finger_server(addr, finger_state, cancel.clone())
        );
    }
    if let Some(ref relay_cfg) = sc.relay
        && relay_cfg.port > 0
    {
        spawn_server!(
            format!("Relay server on port {}", relay_cfg.port),
            usrv::apps::relay::start_relay_server(
                relay_cfg.clone(),
                Some(forward_handle.clone()),
                cancel.clone()
            )
        );
    }

    if let Some(ref mqtt) = sc.mqtt
        && !mqtt.host.is_empty()
    {
        let h = usrv::apps::mqtt::bridge::start_mqtt_bridge(
            mqtt.clone(),
            monitor_tx.clone(),
            node_id_str.clone(),
            cancel.clone(),
        )
        .await;
        server_handles.push(h);
        log::info!("MQTT bridge started ({}:{})", mqtt.host, mqtt.port);
    }

    if let Some(h) = usrv::apps::isp::gateway::start_isp_gateway(
        sc.isp.clone(),
        messages.clone(),
        Some(forward_handle.clone()),
        cancel.clone(),
    ) {
        server_handles.push(h);
        log::info!("ISP gateway started");
    }

    // UPnP port mappings: add, then re-add at half-lease so the
    // gateway never expires them, and release them on shutdown.
    if sc.upnp.enabled {
        let mappings = usrv::apps::upnp::build_mappings(
            svc.http.as_ref().and_then(|c| c.tcp.first()).map_or(0, |b| b.addr.port()),
            svc.telnet.as_ref().and_then(|c| c.tcp.first()).map_or(0, |b| b.addr.port()),
            0, // The engine owns radio-side services; nothing to map here.
            &node_id_str,
        );
        if !mappings.is_empty() {
            let upnp_cancel = cancel.child_token();
            server_handles.push(tokio::spawn(async move {
                let local_ip = std::net::SocketAddrV4::new(std::net::Ipv4Addr::UNSPECIFIED, 0);
                let result = usrv::apps::upnp::upnp_init(&mappings, local_ip).await;
                log::info!(
                    "UPnP: {mapped} mapped, {failed} failed",
                    mapped = result.mapped.len(),
                    failed = result.failed.len(),
                );
                for (mapping, err) in &result.failed {
                    log::warn!("UPnP: port {port} failed: {err}", port = mapping.internal_port);
                }
                let renew_interval = std::time::Duration::from_secs(u64::from(
                    usrv::apps::upnp::DEFAULT_LEASE_SECS / 2,
                ));
                loop {
                    tokio::select! {
                        () = upnp_cancel.cancelled() => break,
                        () = tokio::time::sleep(renew_interval) => {
                            usrv::apps::upnp::upnp_renew(&mappings, local_ip).await;
                        }
                    }
                }
                usrv::apps::upnp::upnp_cleanup(&mappings).await;
            }));
        }
    }

    // Mail maintenance timer.
    tokio::spawn(mail_timer::run_mail_timer(sc.mail.is_some(), wp.clone(), cancel.child_token()));

    match &sc.engine {
        Some(engine) => log::info!("noded up: {my_id} ({my_alias}) — engine at {}", engine.address),
        None => log::info!("noded up: {my_id} ({my_alias}) — protocol engine not attached"),
    }

    // ── Main loop: shutdown coordination only ───────────────────────

    // SIGTERM is how service managers stop a daemon; both it and
    // Ctrl-C must reach the graceful path so telemetry flushes and
    // UPnP mappings are released.
    #[cfg(unix)]
    {
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .map_err(|e| anyhow::anyhow!("Failed to install SIGTERM handler: {e}"))?;
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await.ok();
    log::info!("Shutdown signal received");

    cancel.cancel();
    for handle in server_handles {
        let _ = handle.await;
    }

    log::info!("Shutdown complete.");
    Ok(())
}
