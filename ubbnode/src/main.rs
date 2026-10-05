// SPDX-License-Identifier: ISC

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
//! names one — [`Attached`](sessiond::core::engine::Attached) speaks the
//! session interface to ukza — and boots with
//! [`Unattached`] when they do
//! not, so telnet, SSH, HTTP, mail exchange, and chat are fully
//! functional either way while radio connects are refused honestly.

use std::sync::Arc;

use anyhow::Context as _;
use rand::thread_rng;
use tokio_util::sync::CancellationToken;

use sessiond::apps::auth;
use sessiond::apps::http;
use sessiond::apps::tls;
use sessiond::config::schema::Owner;
use sessiond::config::summary::summary;
use sessiond::config::{Command, Invocation};
use sessiond::core::services::{chat, mail_timer};
use sessiond::core::transport::Unattached;
use sessiond::identity;
use sessiond::types::station;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Parse config before telemetry so config-file settings take effect.
    // Errors go to stderr via anyhow — no logger needed yet.
    let invocation = Invocation::parse(std::env::args().skip(1), "noded.kdl", Owner::Node)?;
    let sc: Arc<station::Config> = Arc::from(invocation.load()?);

    if let Command::AddSysop(operator) = &invocation.command {
        return add_sysop(&sc, operator);
    }
    if matches!(preflight(&invocation, &sc)?, Preflight::Done) {
        return Ok(());
    }

    let signals =
        sessiond::shutdown::Signals::register().context("Failed to install signal handlers")?;

    let _telemetry = sessiond::telemetry::init("noded", &sc.telemetry)?;
    log::info!("noded starting");

    let cancel = CancellationToken::new();
    let wiring = wire(&sc, &cancel)?;
    let mut server_handles = start_servers(&sc, &wiring).await?;

    if let Some(isp) = &sc.isp {
        server_handles.push(sessiond::apps::isp::gateway::start_isp_gateway(
            isp.clone(),
            wiring.stores.messages.clone(),
            Some(wiring.forward.clone()),
            cancel.clone(),
        ));
        log::info!("ISP gateway started");
    }

    start_mail_timer(&sc, &wiring, &cancel);

    let station_label = &wiring.station_label;
    match &sc.tnc {
        Some(engine) => log::info!("noded up: {station_label} — engine at {}", engine.address),
        None => log::info!("noded up: {station_label} — protocol engine not attached"),
    }

    shut_down(signals, &cancel, server_handles).await;
    Ok(())
}

async fn shut_down(
    signals: sessiond::shutdown::Signals,
    cancel: &CancellationToken,
    server_handles: Vec<tokio::task::JoinHandle<()>>,
) {
    signals.received().await;
    log::info!("Shutdown signal received");

    cancel.cancel();
    for handle in server_handles {
        let _ = handle.await;
    }

    log::info!("Shutdown complete.");
}

fn start_mail_timer(sc: &station::Config, wiring: &Wiring, cancel: &CancellationToken) {
    // Mail maintenance timer.
    if sc.mail().is_some() {
        tokio::spawn(mail_timer::run_mail_timer(
            wiring.stores.wp.clone(),
            sessiond::types::time::Clock::system(),
            cancel.child_token(),
        ));
    }
}

enum Preflight {
    Run,
    Done,
}

fn preflight(invocation: &Invocation, sc: &station::Config) -> anyhow::Result<Preflight> {
    let answers_on_tcp = sc.services.as_ref().is_some_and(|svc| {
        svc.telnet.is_some()
            || svc.ssh.is_some()
            || svc
                .spawn
                .iter()
                .flat_map(|s| s.address.iter())
                .any(|a| matches!(a, sessiond::types::config::services::Address::Tcp(_)))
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
        return Ok(Preflight::Done);
    }
    Ok(Preflight::Run)
}

struct Wiring {
    my_id: station::Id,
    station_label: String,
    station: sessiond::apps::session::mode::StationView,
    engine: sessiond::apps::session::mode::EngineHandles,
    stores: sessiond::apps::StoreHandles,
    services: sessiond::apps::ServiceHandles,
    maker: sessiond::apps::session::mode::Maker,
    app_modes: Arc<sessiond::apps::session::mode::AppModes>,
    auth: auth::AuthService,
    forward: sessiond::core::services::forward::ForwardHandle,
    sessions: sessiond::core::sessions::Sessions,
    connector: Arc<dyn sessiond::core::transport::Connector>,
    tls_state: Option<tls::TlsState>,
    cancel: CancellationToken,
    _daemon: Option<sessiond::core::engine::Attached>,
}

impl Wiring {
    fn binding(
        &self,
        addr: std::net::SocketAddr,
        tls: Option<tls::TlsState>,
    ) -> sessiond::apps::serve::Binding {
        sessiond::apps::serve::Binding { addr, cancel: self.cancel.clone(), tls }
    }
}

fn wire(sc: &Arc<station::Config>, cancel: &CancellationToken) -> anyhow::Result<Wiring> {
    let my_id = sc.station.id.clone();
    let my_alias = sc.node_alias().cloned();
    let node_id_str = my_id.to_string();
    let station_label = sessiond::apps::format::station_label(&my_id, my_alias.as_ref());
    log::info!("Station: {station_label}");

    // Which service answers at which callsign.  A conflict here is a
    // configuration error: the station cannot know who was called.
    // Read before the engine is attached, because it is what says
    // where the station answers.
    let destinations =
        sessiond::core::session::Destinations::from_config(sc).map_err(|e| anyhow::anyhow!("{e}"))?;
    for (reaching, alias, quality) in destinations.advertised() {
        log::info!("Advertising {alias} as reaching {reaching} at quality {quality}");
    }

    let sessiond::store::Stores { profiles, wp, hadr, mheard, messages } =
        sessiond::store::open_stores(sc)?;
    if let Err(e) = sessiond::store::profile::seed_station(
        &profiles,
        my_id.operator(),
        my_alias.as_ref(),
        &sc.station.locator,
        jiff::Timestamp::now(),
    ) {
        log::warn!("recording our own station: {e}");
    }
    let sessions = sessiond::core::sessions::Sessions::new();

    // Monitor broadcast channel — created here, cloned to all consumers.
    let (monitor_tx, _) =
        tokio::sync::broadcast::channel(sessiond::core::monitor::MONITOR_BROADCAST_CAPACITY);
    let (datagram_tx, _) =
        tokio::sync::broadcast::channel(sessiond::core::transport::DATAGRAM_BROADCAST_CAPACITY);

    let connector = attach_engine(sc, &my_id, &destinations, &monitor_tx, &datagram_tx);

    // Monitor log ring buffer + subscriber task.
    let monitor_log =
        sessiond::core::monitor::MonitorLog::new(sessiond::core::monitor::MONITOR_LOG_CAPACITY);
    sessiond::core::monitor::spawn_monitor_log(monitor_log.clone(), &monitor_tx, cancel.child_token());
    sessiond::core::monitor::spawn_mheard_updater(&monitor_tx, mheard.clone(), cancel.child_token());

    let identities =
        sessiond::identity::store::Handle::open(&sessiond::store::db_path(sc, "identity.db")?)?;
    let identity = sessiond::identity::Local::new(identities);
    let auth = auth::AuthService::new(auth::Config::from(sc.as_ref()), identity);

    // Resolve TLS configuration.
    let tls_state = tls::resolve(sc.tls.as_ref(), &node_id_str)
        .map_err(|e| anyhow::anyhow!("TLS configuration error: {e}"))?;
    if tls_state.is_some() {
        log::info!("TLS enabled for all internet-facing servers");
    }

    let stores = sessiond::apps::StoreHandles { messages, profiles, wp, hadr, mheard };
    let Engines { chat, convers, forward } = spawn_engines(sc, &my_id, &connector, &stores, cancel);
    let aprs = connect_aprs(sc);
    spawn_beacons(sc, &connector, &my_id, &stores, cancel);

    // The shared session wiring: the Maker (machinery modes) and the
    // application mode registry — every server that runs sessions
    // shares them.
    let station = sessiond::apps::session::mode::StationView {
        my_id: my_id.clone(),
        my_alias,
        config: Arc::clone(sc),
        monitor_log,
        started_at: jiff::Timestamp::now(),
    };
    let engine = sessiond::apps::session::mode::EngineHandles {
        connector: connector.clone(),
        sessions: sessions.clone(),
        monitor_tx: monitor_tx.clone(),
        capture: sessiond::core::monitor::Capture::default(),
    };
    let services = sessiond::apps::ServiceHandles {
        forward: Some(forward.clone()),
        chat,
        convers,
        aprs,
        bbs_config: sessiond::mail::BbsConfig::from_station_config(sc),
    };
    let maker = sessiond::apps::session::mode::Maker::with_mail(
        station.clone(),
        engine.clone(),
        sessiond::apps::session::mode::MailHandles {
            clock: sessiond::types::time::Clock::system(),
            messages: stores.messages.clone(),
            profiles: stores.profiles.clone(),
            forward: forward.clone(),
            identity: auth.identity().clone(),
        },
    );
    let app_modes: Arc<sessiond::apps::session::mode::AppModes> =
        Arc::new(sessiond::apps::app_modes(&station, &engine, &stores, &services, &auth));

    // The router that hands each incoming session to its service.
    let router: Arc<dyn sessiond::core::session::Router> =
        Arc::new(sessiond::apps::session_router::ServiceRouter::new(
            destinations,
            sessiond::apps::session::mode::Machinery {
                clock: sessiond::types::time::Clock::system(),
                maker: maker.clone(),
                app_modes: app_modes.clone(),
                sessions: sessions.clone(),
                node_id: my_id.clone(),
            },
            auth.clone(),
            stores.messages.clone(),
            stores.mheard.clone(),
            services.chat.clone(),
        ));
    connector.listen(router.clone());
    let _daemon = sc.daemon.as_ref().map(|daemon| {
        let attached = sessiond::core::engine::Attached::attach(
            &daemon.address,
            sessiond::core::engine::Listeners::terminals(sc),
            monitor_tx.clone(),
            datagram_tx.clone(),
        );
        sessiond::core::transport::Connector::listen(&attached, router.clone());
        log::info!("Session daemon: {}", daemon.address);
        attached
    });

    Ok(Wiring {
        my_id,
        station_label,
        station,
        engine,
        stores,
        services,
        maker,
        app_modes,
        auth,
        forward,
        sessions,
        connector,
        tls_state,
        cancel: cancel.clone(),
        _daemon,
    })
}

// The protocol-engine interface: attached where the operator says
// the engine is, and honestly unattached when they name none.
fn attach_engine(
    sc: &station::Config,
    my_id: &station::Id,
    destinations: &sessiond::core::session::Destinations,
    monitor_tx: &tokio::sync::broadcast::Sender<sessiond::core::monitor::MonitorFrame>,
    datagram_tx: &tokio::sync::broadcast::Sender<sessiond::core::transport::Datagram>,
) -> Arc<dyn sessiond::core::transport::Connector> {
    match &sc.tnc {
        Some(engine) => {
            let listeners = sessiond::core::engine::Listeners::new(
                my_id,
                sc.netrom.as_ref().map(|netrom| &netrom.id),
                destinations,
            );
            let attached = sessiond::core::engine::Attached::attach(
                &engine.address,
                listeners,
                monitor_tx.clone(),
                datagram_tx.clone(),
            );
            log::info!("Protocol engine: {}", engine.address);
            Arc::new(attached)
        }
        None => Arc::new(Unattached),
    }
}

struct Engines {
    chat: Option<chat::Handle>,
    convers: Option<sessiond::core::services::convers::Handle>,
    forward: sessiond::core::services::forward::ForwardHandle,
}

fn spawn_engines(
    sc: &station::Config,
    my_id: &station::Id,
    connector: &Arc<dyn sessiond::core::transport::Connector>,
    stores: &sessiond::apps::StoreHandles,
    cancel: &CancellationToken,
) -> Engines {
    // Chat engine task.
    let chat_config = sessiond::chat::Config::from_station_config(sc, my_id);
    let chat = chat_config
        .enabled
        .then(|| chat::spawn_chat_task(chat_config, connector.clone(), cancel.child_token()));

    // The CONVERS conference, and the links to other hosts it keeps up.
    let convers = sc.services.as_ref().and_then(|s| s.convers.as_ref()).map(|convers| {
        sessiond::core::services::convers::spawn(convers, my_id, connector, cancel.child_token())
    });

    // Forward engine task — spawned before the Maker so its handle is
    // available to SMTP, NNTP, the ISP gateway, and session modes.
    let forward_engine = sessiond::mail::ForwardEngine::from_station_config(sc, my_id.clone());
    let hk_config = sessiond::mail::HousekeepingConfig::from_station_config(sc);
    let maint_interval = sc.mail().and_then(|m| m.maint.as_ref()).map(|maint| maint.interval);
    let forward = sessiond::apps::forward::task::spawn_forward_task(
        sessiond::apps::forward::task::Setup {
            clock: sessiond::types::time::Clock::system(),
            engine: forward_engine,
            housekeeping: hk_config.unwrap_or_default(),
            stores: stores.clone(),
            autofwd: sc.mail().map(|mail| mail.autofwd.clone()).unwrap_or_default(),
            maint_interval,
            connector: connector.clone(),
            my_id: my_id.clone(),
            wp_enabled: sc.mail().is_some_and(|mail| mail.wp_enabled),
            wp_broadcast_to: sc.mail().map(|mail| mail.wp_broadcast_to.clone()).unwrap_or_default(),
        },
        cancel.child_token(),
    );
    Engines { chat, convers, forward }
}

fn connect_aprs(sc: &station::Config) -> Option<aprsd::client::Client> {
    sc.aprs().and_then(|aprs| match aprsd::client::Client::connect(&aprs.address.to_string()) {
        Ok(client) => {
            log::info!("APRS daemon: {}", aprs.address);
            Some(client)
        }
        Err(e) => {
            log::error!("APRS daemon at {} is unreachable: {e}", aprs.address);
            None
        }
    })
}

fn spawn_beacons(
    sc: &station::Config,
    connector: &Arc<dyn sessiond::core::transport::Connector>,
    my_id: &station::Id,
    stores: &sessiond::apps::StoreHandles,
    cancel: &CancellationToken,
) {
    let trimming =
        sc.services.as_ref().and_then(|svc| svc.heard.as_ref()).cloned().unwrap_or_default();
    sessiond::core::services::heard::spawn(&trimming, stores.mheard.clone(), cancel.child_token());

    if let Some(beacons) = sc.services.as_ref().map(|svc| svc.beacons.as_slice())
        && !beacons.is_empty()
    {
        let running =
            sessiond::core::services::beacon::spawn(beacons, connector, my_id, &cancel.child_token());
        log::info!("{running} beacon(s) running");
    }
    if let Some(beacon) = sc.mail().and_then(|mail| mail.beacon.as_ref()) {
        sessiond::mail::ui_beacon::spawn(
            beacon,
            connector.clone(),
            my_id.clone(),
            stores.messages.clone(),
            cancel.child_token(),
        );
        log::info!("mail beacons every {}", sessiond::types::duration::friendly(beacon.every));
    }
}

async fn start_servers(
    sc: &station::Config,
    w: &Wiring,
) -> anyhow::Result<Vec<tokio::task::JoinHandle<()>>> {
    let mut server_handles: Vec<tokio::task::JoinHandle<()>> = Vec::new();

    // A config that names no services gets the station defaults
    // (telnet, SSH, HTTP).
    let svc = sc
        .services
        .clone()
        .unwrap_or_else(sessiond::types::config::services::ServicesConfig::station_defaults);

    // A binding that names its own certificate serves it; any other
    // serves the station's.
    let tls_for = |binding: &sessiond::types::config::services::TcpBinding| -> anyhow::Result<Option<tls::TlsState>> {
        match &binding.tls {
            Some(own) => Ok(Some(tls::load_from_pem(&own.cert, &own.key).map_err(|e| {
                anyhow::anyhow!("TLS configuration error on {}: {e}", binding.addr)
            })?)),
            None => Ok(w.tls_state.clone()),
        }
    };

    let mail = svc.bbs.as_ref();
    if let Some(cfg) = &svc.http {
        serve("HTTP", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            http::start_http_server(
                addr,
                http::HttpState {
                    clock: sessiond::types::time::Clock::system(),
                    station: w.station.clone(),
                    engine: w.engine.clone(),
                    stores: w.stores.clone(),
                    services: w.services.clone(),
                    maker: w.maker.clone(),
                    app_modes: w.app_modes.clone(),
                    auth: w.auth.clone(),
                    secure: tls.is_some(),
                },
                std::sync::Arc::new(http::metrics::Metrics::new()),
                w.cancel.clone(),
                tls,
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.listeners.smtp.as_ref()) {
        serve("SMTP", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            sessiond::apps::smtp::start_smtp_server(
                w.binding(addr, tls),
                w.auth.clone(),
                w.my_id.clone(),
                Some(w.forward.clone()),
                sc.isp.is_some(),
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.listeners.pop3.as_ref()) {
        serve("POP3", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            sessiond::apps::pop3::start_pop3_server(
                w.binding(addr, tls),
                w.auth.clone(),
                w.my_id.clone(),
                w.stores.messages.clone(),
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.listeners.nntp.as_ref()) {
        serve("NNTP", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            sessiond::apps::nntp::server::start_nntp_server(
                w.binding(addr, tls),
                w.auth.clone(),
                w.my_id.clone(),
                w.stores.messages.clone(),
                Some(w.forward.clone()),
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.listeners.imap.as_ref()) {
        serve("IMAP", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            sessiond::apps::imap::server::start_imap_server(
                w.binding(addr, tls),
                w.auth.clone(),
                w.my_id.clone(),
                w.stores.messages.clone(),
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.listeners.ftp.as_ref()) {
        serve("FTP", &cfg.tcp, &tls_for, &mut server_handles, |addr, _tls| {
            sessiond::apps::ftp::start_ftp_server(
                addr,
                cfg.passive_ports,
                w.auth.clone(),
                w.my_id.clone(),
                w.stores.messages.clone(),
                w.cancel.clone(),
            )
        })
        .await?;
    }
    if let Some(cfg) = &svc.finger {
        serve("Finger", &cfg.tcp, &tls_for, &mut server_handles, |addr, _tls| {
            sessiond::apps::finger::start_finger_server(
                addr,
                sessiond::apps::finger::FingerState {
                    node_id: w.my_id.clone(),
                    sessions: w.sessions.view(),
                    profiles: w.stores.profiles.clone(),
                },
                w.cancel.clone(),
            )
        })
        .await?;
    }
    if let Some(cfg) = &svc.relay {
        serve("Relay", &cfg.tcp, &tls_for, &mut server_handles, |addr, _tls| {
            sessiond::apps::relay::start_relay_server(
                addr,
                cfg.fallback_to_relay,
                if cfg.authenticate {
                    sessiond::apps::relay::Login::Checked(w.auth.clone())
                } else {
                    sessiond::apps::relay::Login::Open
                },
                w.connector.clone(),
                Some(w.forward.clone()),
                w.cancel.clone(),
            )
        })
        .await?;
    }

    // UPnP port mappings: add, then re-add at half-lease so the
    // gateway never expires them, and release them on shutdown.
    if svc.upnp.is_some() {
        server_handles.push(tokio::spawn(sessiond::apps::upnp::run(
            svc.clone(),
            w.my_id.clone(),
            w.cancel.child_token(),
        )));
    }
    Ok(server_handles)
}

async fn serve<F, Fut>(
    name: &str,
    bindings: &sessiond::types::config::services::Bindings,
    tls_for: &dyn Fn(
        &sessiond::types::config::services::TcpBinding,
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
    operator: &sessiond::types::station::Callsign,
) -> anyhow::Result<()> {
    let path = sessiond::store::db_path(sc, "identity.db")?;
    let password = ask_password(&format!("password for {operator}: "))?;
    let store = identity::store::Handle::open(&path)?;
    identity::add_sysop(&store, &mut thread_rng(), &sc.station.password_hash, operator, &password)?;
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
