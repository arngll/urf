// SPDX-License-Identifier: MIT

//! Entry point for noded, the node/BBS/mail application.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md)
//!
//! Sets up tracing, parses the KDL configuration,
//! opens the stores, wires the session subsystems, and starts every
//! configured server.  All subsystem logic lives in its owning task —
//! main.rs is pure construction and wiring.
//!
//! The station attaches to the protocol engine when the operator
//! names one — [`Attached`](usrv::core::engine::Attached) speaks the
//! session interface to ukza — and boots with
//! [`Unattached`] when they do
//! not, so telnet, SSH, HTTP, mail exchange, and chat are fully
//! functional either way while radio connects are refused honestly.

use std::sync::Arc;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use usrv::apps::auth;
use usrv::apps::http;
use usrv::apps::tls;
use usrv::config::schema::Owner;
use usrv::config::summary::summary;
use usrv::config::{Command, Invocation};
use usrv::core::services::{chat, mail_timer};
use usrv::core::transport::Unattached;
use usrv::types::station;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Parse config before telemetry so config-file settings take effect.
    // Errors go to stderr via anyhow — no logger needed yet.
    let invocation = Invocation::parse(std::env::args().skip(1), "noded.kdl", Owner::Node)?;
    let sc: &'static station::Config = Box::leak(invocation.load()?);

    if let Command::AddSysop(operator) = &invocation.command {
        return add_sysop(sc, operator);
    }

    let answers_on_tcp = sc.services.as_ref().is_some_and(|svc| {
        svc.telnet.is_some()
            || svc.ssh.is_some()
            || svc
                .spawn
                .iter()
                .flat_map(|s| s.address.iter())
                .any(|a| matches!(a, usrv::types::config::services::Address::Tcp(_)))
    });
    if answers_on_tcp && sc.daemon.is_none() {
        anyhow::bail!(
            "'{}' configures telnet, SSH or a spawn port on TCP, which usrv serves; \
             name usrv in a daemon section",
            invocation.config_path
        );
    }
    if invocation.command == Command::Check {
        for line in summary(sc) {
            println!("{line}");
        }
        return Ok(());
    }

    let _telemetry = usrv::telemetry::init("noded", &sc.telemetry)?;

    let my_id = sc.station.id.clone();
    let my_alias = sc.node_alias().cloned();
    let node_id_str = my_id.to_string();

    log::info!("noded starting");
    let station_label = usrv::apps::format::station_label(&my_id, my_alias.as_ref());
    log::info!("Station: {station_label}");

    // Which service answers at which callsign.  A conflict here is a
    // configuration error: the station cannot know who was called.
    // Read before the engine is attached, because it is what says
    // where the station answers.
    let destinations =
        usrv::core::session::Destinations::from_config(sc).map_err(|e| anyhow::anyhow!("{e}"))?;
    for (reaching, alias, quality) in destinations.advertised() {
        log::info!("Advertising {alias} as reaching {reaching} at quality {quality}");
    }

    let usrv::store::Stores { profiles, wp, hadr, mheard, messages } =
        usrv::store::open_stores(sc)?;
    if let Err(e) = usrv::store::profile::seed_station(
        &profiles,
        my_id.operator(),
        my_alias.as_ref(),
        &sc.station.locator,
    ) {
        log::warn!("recording our own station: {e}");
    }
    let sessions = usrv::core::sessions::Sessions::new();
    let cancel = CancellationToken::new();

    // Monitor broadcast channel — created here, cloned to all consumers.
    let (monitor_tx, _) =
        tokio::sync::broadcast::channel(usrv::core::monitor::MONITOR_BROADCAST_CAPACITY);
    let (datagram_tx, _) =
        tokio::sync::broadcast::channel(usrv::core::transport::DATAGRAM_BROADCAST_CAPACITY);

    // The protocol-engine interface: attached where the operator says
    // the engine is, and honestly unattached when they name none.
    let connector: Arc<dyn usrv::core::transport::Connector> = match &sc.tnc {
        Some(engine) => {
            let listeners = usrv::core::engine::Listeners::new(
                &my_id,
                sc.netrom.as_ref().map(|netrom| &netrom.id),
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
    let monitor_log =
        usrv::core::monitor::MonitorLog::new(usrv::core::monitor::MONITOR_LOG_CAPACITY);
    usrv::core::monitor::spawn_monitor_log(monitor_log.clone(), &monitor_tx, cancel.child_token());
    usrv::core::monitor::spawn_mheard_updater(&monitor_tx, mheard.clone(), cancel.child_token());

    let identities =
        usrv::identity::store::Handle::open(&usrv::store::db_path(sc, "identity.db")?)?;
    let identity = usrv::identity::Local::new(identities);
    let auth = auth::AuthService::new(auth::Config::from(sc), identity);

    // Resolve TLS configuration.
    let tls_state = tls::resolve(sc.tls.as_ref(), &node_id_str)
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

    // The CONVERS conference, and the links to other hosts it keeps up.
    let convers_handle = sc.services.as_ref().and_then(|s| s.convers.as_ref()).map(|convers| {
        usrv::core::services::convers::spawn(
            convers,
            my_id.clone(),
            connector.clone(),
            cancel.child_token(),
        )
    });

    // Forward engine task — spawned before the Maker so its handle is
    // available to SMTP, NNTP, the ISP gateway, and session modes.
    let forward_engine = usrv::mail::ForwardEngine::from_station_config(sc, node_id_str.clone());
    let hk_config = usrv::mail::HousekeepingConfig::from_station_config(sc);
    let maint_interval = sc.mail().and_then(|m| m.maint.as_ref()).map(|maint| maint.interval);
    let forward_handle = usrv::apps::forward::task::spawn_forward_task(
        forward_engine,
        hk_config.unwrap_or_default(),
        messages.clone(),
        profiles.clone(),
        wp.clone(),
        hadr.clone(),
        sc.mail().map(|mail| mail.autofwd.clone()).unwrap_or_default(),
        maint_interval,
        connector.clone(),
        my_id.clone(),
        cancel.child_token(),
    );

    // APRS engine task, with the optional APRS-IS uplink.
    let offered = connector.ports();
    let aprs_handle = sc.aprs().map(|aprs| {
        let engine = usrv::aprs::engine::Engine::for_service(aprs, &offered);
        let uplink = aprs.igate.as_ref().map(|igate| {
            let config = usrv::apps::aprs_is::IsClientConfig {
                host: igate.host.clone(),
                port: igate.port,
                id: aprs.id.to_string(),
                passcode: igate.passcode,
                filter: igate.filter.clone(),
            };
            (config, mpsc::channel(64))
        });
        let handle = usrv::core::services::aprs::spawn(
            engine,
            connector.clone(),
            uplink.as_ref().map(|(_, (tx, _))| tx.clone()),
            datagram_tx.subscribe(),
            cancel.child_token(),
        );
        if let Some((cfg, (_, rx))) = uplink {
            log::info!("APRS-IS: client connecting to {}:{}", cfg.host, cfg.port);
            usrv::apps::aprs_is::spawn_is_client(cfg, handle.clone(), rx, cancel.child_token());
        }
        handle
    });

    let trimming =
        sc.services.as_ref().and_then(|svc| svc.heard.as_ref()).cloned().unwrap_or_default();
    usrv::core::services::heard::spawn(&trimming, mheard.clone(), cancel.child_token());

    if let Some(beacons) = sc.services.as_ref().map(|svc| svc.beacons.as_slice())
        && !beacons.is_empty()
    {
        let running = usrv::core::services::beacon::spawn(
            beacons,
            connector.clone(),
            my_id.clone(),
            &offered,
            cancel.child_token(),
        );
        log::info!("{running} beacon(s) running");
    }
    if let Some(beacon) = sc.mail().and_then(|mail| mail.beacon.as_ref())
        && usrv::mail::ui_beacon::spawn(
            beacon,
            connector.clone(),
            my_id.clone(),
            &offered,
            messages.clone(),
            cancel.child_token(),
        )
    {
        log::info!("mail beacons every {:?}", beacon.every);
    }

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
        capture: usrv::core::monitor::Capture::default(),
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
        convers: convers_handle.clone(),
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
            identity: auth.identity().clone(),
        },
    );
    let app_modes: Arc<usrv::apps::session::mode::AppModes> =
        Arc::new(usrv::apps::app_modes(&station, &engine, &stores, &services, &auth));

    // The router that hands each incoming session to its service.
    let router: Arc<dyn usrv::core::session::Router> =
        Arc::new(usrv::apps::session_router::ServiceRouter::new(
            destinations,
            maker.clone(),
            app_modes.clone(),
            sessions.clone(),
            my_id.clone(),
            auth.clone(),
            messages.clone(),
            mheard.clone(),
        ));
    connector.listen(router.clone());
    let _daemon = sc.daemon.as_ref().map(|daemon| {
        let attached = usrv::core::engine::Attached::attach(
            &daemon.address,
            usrv::core::engine::Listeners::terminals(sc),
            monitor_tx.clone(),
            datagram_tx.clone(),
        );
        usrv::core::transport::Connector::listen(&attached, router.clone());
        log::info!("Session daemon: {}", daemon.address);
        attached
    });

    // ---- Servers ----

    let mut server_handles: Vec<tokio::task::JoinHandle<()>> = Vec::new();

    // A config that names no services gets the station defaults
    // (telnet, SSH, HTTP).
    let svc = sc
        .services
        .clone()
        .unwrap_or_else(usrv::types::config::services::ServicesConfig::station_defaults);

    // A binding that names its own certificate serves it; any other
    // serves the station's.
    let tls_for = |binding: &usrv::types::config::services::TcpBinding| -> anyhow::Result<Option<tls::TlsState>> {
        match &binding.tls {
            Some(own) => Ok(Some(tls::load_from_pem(&own.cert, &own.key).map_err(|e| {
                anyhow::anyhow!("TLS configuration error on {}: {e}", binding.addr)
            })?)),
            None => Ok(tls_state.clone()),
        }
    };

    let mail = svc.bbs.as_ref();
    if let Some(cfg) = &svc.http {
        serve("HTTP", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            http::start_http_server(
                http::Config { addr },
                http::HttpState {
                    station: station.clone(),
                    engine: engine.clone(),
                    stores: stores.clone(),
                    services: services.clone(),
                    node_id_str: node_id_str.clone(),
                    maker: maker.clone(),
                    app_modes: app_modes.clone(),
                    auth: auth.clone(),
                    secure: tls.is_some(),
                },
                std::sync::Arc::new(http::metrics::Metrics::new()),
                cancel.clone(),
                tls,
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.smtp.as_ref()) {
        serve("SMTP", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            usrv::apps::smtp::start_smtp_server(
                addr,
                auth.clone(),
                my_id.clone(),
                Some(forward_handle.clone()),
                cancel.clone(),
                tls,
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.pop3.as_ref()) {
        serve("POP3", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            usrv::apps::pop3::start_pop3_server(
                addr,
                auth.clone(),
                my_id.clone(),
                messages.clone(),
                cancel.clone(),
                tls,
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.nntp.as_ref()) {
        serve("NNTP", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            usrv::apps::nntp::server::start_nntp_server(
                addr,
                auth.clone(),
                my_id.clone(),
                messages.clone(),
                Some(forward_handle.clone()),
                cancel.clone(),
                tls,
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.imap.as_ref()) {
        serve("IMAP", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            usrv::apps::imap::server::start_imap_server(
                addr,
                auth.clone(),
                my_id.clone(),
                messages.clone(),
                cancel.clone(),
                tls,
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.ftp.as_ref()) {
        serve("FTP", &cfg.tcp, &tls_for, &mut server_handles, |addr, _tls| {
            usrv::apps::ftp::start_ftp_server(
                addr,
                cfg.passive_ports,
                auth.clone(),
                my_id.clone(),
                messages.clone(),
                cancel.clone(),
            )
        })
        .await?;
    }
    if let Some(cfg) = &svc.finger {
        serve("Finger", &cfg.tcp, &tls_for, &mut server_handles, |addr, _tls| {
            usrv::apps::finger::start_finger_server(
                addr,
                usrv::apps::finger::FingerState {
                    node_id: my_id.clone(),
                    sessions: sessions.view(),
                    profiles: profiles.clone(),
                },
                cancel.clone(),
            )
        })
        .await?;
    }
    if let Some(cfg) = &svc.relay {
        serve("Relay", &cfg.tcp, &tls_for, &mut server_handles, |addr, _tls| {
            usrv::apps::relay::start_relay_server(
                addr,
                cfg.fallback_to_relay,
                if cfg.authenticate {
                    usrv::apps::relay::Login::Checked(auth.clone())
                } else {
                    usrv::apps::relay::Login::Open
                },
                connector.clone(),
                Some(forward_handle.clone()),
                cancel.clone(),
            )
        })
        .await?;
    }

    if let Some(mqtt) = sc.mqtt() {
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

    if let Some(isp) = &sc.isp {
        server_handles.push(usrv::apps::isp::gateway::start_isp_gateway(
            isp.clone(),
            messages.clone(),
            Some(forward_handle.clone()),
            cancel.clone(),
        ));
        log::info!("ISP gateway started");
    }

    // UPnP port mappings: add, then re-add at half-lease so the
    // gateway never expires them, and release them on shutdown.
    if svc.upnp.is_some() {
        let mappings = usrv::apps::upnp::build_mappings(
            svc.http.as_ref().map(|c| c.tcp.first().addr.port()),
            svc.telnet.as_ref().map(|c| c.tcp.first().addr.port()),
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
    tokio::spawn(mail_timer::run_mail_timer(sc.mail().is_some(), wp.clone(), cancel.child_token()));

    match &sc.tnc {
        Some(engine) => log::info!("noded up: {station_label} — engine at {}", engine.address),
        None => log::info!("noded up: {station_label} — protocol engine not attached"),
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

async fn serve<F, Fut>(
    name: &str,
    bindings: &usrv::types::config::services::Bindings,
    tls_for: &dyn Fn(
        &usrv::types::config::services::TcpBinding,
    ) -> anyhow::Result<Option<tls::TlsState>>,
    handles: &mut Vec<tokio::task::JoinHandle<()>>,
    start: F,
) -> anyhow::Result<()>
where
    F: Fn(std::net::SocketAddr, Option<tls::TlsState>) -> Fut,
    Fut: std::future::Future<Output = Result<tokio::task::JoinHandle<()>, std::io::Error>>,
{
    for binding in bindings.iter() {
        let addr = binding.addr;
        match start(addr, tls_for(binding)?).await {
            Ok(handle) => {
                log::info!("{name} server on {addr} started");
                handles.push(handle);
            }
            Err(e) => log::error!("{name} server on {addr} failed to start: {e}"),
        }
    }
    Ok(())
}

fn add_sysop(
    sc: &station::Config,
    operator: &usrv::types::station::Callsign,
) -> anyhow::Result<()> {
    let path = usrv::store::db_path(sc, "identity.db")?;
    let password = ask_password(&format!("password for {operator}: "))?;
    let store = usrv::identity::store::Handle::open(&path)?;
    usrv::identity::add_sysop(&store, operator, &password)?;
    eprintln!("{operator} holds the sysop role in {}", path.display());
    eprintln!("PASSWORD at the node prompt proves it.");
    Ok(())
}

fn ask_password(prompt: &str) -> anyhow::Result<String> {
    use std::io::{BufRead, IsTerminal};
    let stdin = std::io::stdin();
    // Not a terminal: the password is piped in, and there is no echo
    // to turn off and no prompt worth writing.
    if !stdin.is_terminal() {
        let mut line = String::new();
        stdin.lock().read_line(&mut line)?;
        return Ok(line.trim_end_matches(['\r', '\n']).to_string());
    }
    Ok(rpassword::prompt_password(prompt)?)
}
