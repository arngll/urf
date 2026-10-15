// SPDX-License-Identifier: ISC

//! Entry point for ubbnode, the node/BBS/mail application.
//!
//! Design: [session-daemon](/docs/sessiond/design/session-daemon.md)
//!
//! Sets up tracing, parses the KDL configuration,
//! opens the stores, wires the session subsystems, and starts every
//! configured server.  All subsystem logic lives in its owning task —
//! main.rs is pure construction and wiring.
//!
//! The station attaches to the protocol engine when the operator
//! names one — [`Attached`](urf::engine::Attached) speaks the
//! session interface to packetd — and boots with
//! [`Unattached`] when they do
//! not, so telnet, SSH, HTTP, mail exchange, and chat are fully
//! functional either way while radio connects are refused honestly.

use std::sync::Arc;

use anyhow::Context as _;
use tokio_util::sync::CancellationToken;

use ubbnode::http;
use ubbnode::services::chat;
use ubbnode::services::mail_timer;
use urf::auth;
use urf::config::Command;
use urf::config::Invocation;
use urf::config::schema::Owner;
use urf::config::summary::summary;
use urf::identity;
use urf::tls;
use urf::transport::Unattached;
use urf::types::station;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Parse config before telemetry so config-file settings take effect.
    // Errors go to stderr via anyhow — no logger needed yet.
    let invocation = Invocation::parse(std::env::args().skip(1), "ubbnode.kdl", Owner::Node)?;
    let sc: Arc<urf::config::Config> = Arc::from(invocation.load()?);

    if let Command::AddSysop(operator) = &invocation.command {
        return add_sysop(&sc, operator);
    }
    if matches!(preflight(&invocation, &sc)?, Preflight::Done) {
        return Ok(());
    }

    let signals =
        urf::shutdown::Signals::register().context("Failed to install signal handlers")?;

    let _telemetry = urf::telemetry::init("ubbnode", &sc.telemetry)?;
    log::info!("ubbnode starting");

    let cancel = CancellationToken::new();
    let wiring = wire(&sc, &cancel)?;
    let mut server_handles = start_servers(&sc, &wiring).await?;

    if let Some(isp) = &sc.isp {
        server_handles.push(ubbnode::isp::gateway::start_isp_gateway(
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
        Some(engine) => log::info!("ubbnode up: {station_label} — engine at {}", engine.address),
        None => log::info!("ubbnode up: {station_label} — protocol engine not attached"),
    }

    shut_down(signals, &cancel, server_handles).await;
    Ok(())
}

async fn shut_down(
    signals: urf::shutdown::Signals,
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

fn start_mail_timer(sc: &urf::config::Config, wiring: &Wiring, cancel: &CancellationToken) {
    // Mail maintenance timer.
    if sc.mail().is_some() {
        tokio::spawn(mail_timer::run_mail_timer(
            wiring.stores.wp.clone(),
            urf::types::time::Clock::system(),
            cancel.child_token(),
        ));
    }
}

enum Preflight {
    Run,
    Done,
}

fn preflight(invocation: &Invocation, sc: &urf::config::Config) -> anyhow::Result<Preflight> {
    let answers_on_tcp = sc.services.as_ref().is_some_and(|svc| {
        svc.telnet.is_some()
            || svc.ssh.is_some()
            || svc
                .spawn
                .iter()
                .flat_map(|s| s.address.iter())
                .any(|a| matches!(a, urf::config::services::Address::Tcp(_)))
    });
    if answers_on_tcp && sc.daemon.is_none() {
        anyhow::bail!(
            "'{}' configures telnet, SSH or a spawn port on TCP, which sessiond serves; \
             name sessiond in a daemon section",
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
    station: ubbnode::session::mode::StationView,
    engine: ubbnode::session::mode::EngineHandles,
    stores: ubbnode::store::StoreHandles,
    services: ubbnode::services::ServiceHandles,
    maker: ubbnode::session::mode::Maker,
    app_modes: Arc<ubbnode::session::mode::AppModes>,
    auth: auth::AuthService,
    forward: ubbnode::forward::service::ForwardHandle,
    sessions: urf::sessions::Sessions,
    connector: Arc<dyn urf::transport::Connector>,
    tls_state: Option<tls::TlsState>,
    cancel: CancellationToken,
    _daemon: Option<urf::engine::Attached>,
}

impl Wiring {
    fn binding(
        &self,
        addr: std::net::SocketAddr,
        tls: Option<tls::TlsState>,
    ) -> urf::serve::Binding {
        urf::serve::Binding { addr, cancel: self.cancel.clone(), tls }
    }
}

fn open_stores(
    sc: &urf::config::Config,
) -> anyhow::Result<(ubbnode::store::Stores, identity::store::Handle)> {
    let identity_db = urf::store::db_path(sc, "identity.db")?;
    let (stores, identities) = std::thread::scope(|scope| {
        let identities = scope.spawn(|| identity::store::Handle::open(&identity_db));
        let stores = ubbnode::store::open_stores(sc);
        (stores, ubbnode::store::opened(identities))
    });
    Ok((stores?, identities?))
}

fn wire(sc: &Arc<urf::config::Config>, cancel: &CancellationToken) -> anyhow::Result<Wiring> {
    let my_id = sc.station.id;
    let my_alias = sc.node_alias().cloned();
    let node_id_str = my_id.to_string();
    let station_label = ubbnode::command::format::station_label(&my_id, my_alias.as_ref());
    log::info!("Station: {station_label}");

    // Which service answers at which callsign.  A conflict here is a
    // configuration error: the station cannot know who was called.
    // Read before the engine is attached, because it is what says
    // where the station answers.
    let destinations =
        urf::session::Destinations::from_config(sc).map_err(|e| anyhow::anyhow!("{e}"))?;
    for (reaching, alias, quality) in destinations.advertised() {
        log::info!("Advertising {alias} as reaching {reaching} at quality {quality}");
    }

    let (stores, identities) = open_stores(sc)?;
    let ubbnode::store::Stores { profiles, wp, hadr, mheard, messages } = stores;
    if let Err(e) = ubbnode::store::profile::seed_station(
        &profiles,
        my_id.operator(),
        my_alias.as_ref(),
        &sc.station.locator,
        jiff::Timestamp::now(),
    ) {
        log::warn!("recording our own station: {e}");
    }
    let sessions = urf::sessions::Sessions::new();

    // Monitor broadcast channel — created here, cloned to all consumers.
    let (monitor_tx, _) = tokio::sync::broadcast::channel(urf::monitor::MONITOR_BROADCAST_CAPACITY);
    let (datagram_tx, _) =
        tokio::sync::broadcast::channel(urf::transport::DATAGRAM_BROADCAST_CAPACITY);

    let connector = attach_engine(sc, &my_id, &destinations, &monitor_tx, &datagram_tx);

    // Monitor log ring buffer + subscriber task.
    let monitor_log = urf::monitor::MonitorLog::new(urf::monitor::MONITOR_LOG_CAPACITY);
    urf::monitor::spawn_monitor_log(monitor_log.clone(), &monitor_tx, cancel.child_token());
    ubbnode::services::mheard::spawn_mheard_updater(
        &monitor_tx,
        mheard.clone(),
        cancel.child_token(),
    );

    let identity = urf::identity::Local::new(identities);
    let auth = auth::AuthService::new(auth::Config::from(sc.as_ref()), identity);

    // Resolve TLS configuration.
    let tls_state = tls::resolve(sc.tls.as_ref(), &node_id_str)
        .map_err(|e| anyhow::anyhow!("TLS configuration error: {e}"))?;
    if tls_state.is_some() {
        log::info!("TLS certificate ready for the bindings that say tls");
    }

    let stores = ubbnode::store::StoreHandles { messages, profiles, wp, hadr, mheard };
    let Engines { chat, convers, forward } = spawn_engines(sc, &my_id, &connector, &stores, cancel);
    let aprs = connect_aprs(sc);
    spawn_beacons(sc, &connector, &my_id, &stores, cancel);

    // The shared session wiring: the Maker (machinery modes) and the
    // application mode registry — every server that runs sessions
    // shares them.
    let station = ubbnode::session::mode::StationView {
        my_id,
        my_alias,
        config: Arc::clone(sc),
        monitor_log,
        started_at: jiff::Timestamp::now(),
    };
    let engine = ubbnode::session::mode::EngineHandles {
        connector: connector.clone(),
        sessions: sessions.clone(),
        monitor_tx: monitor_tx.clone(),
        capture: urf::monitor::Capture::default(),
    };
    let services = ubbnode::services::ServiceHandles {
        forward: Some(forward.clone()),
        chat,
        convers,
        aprs,
        bbs_config: ubbnode::mail::BbsConfig::from_station_config(sc),
    };
    let maker = ubbnode::session::mode::Maker::with_mail(
        station.clone(),
        engine.clone(),
        ubbnode::session::mode::MailHandles {
            clock: urf::types::time::Clock::system(),
            messages: stores.messages.clone(),
            profiles: stores.profiles.clone(),
            forward: forward.clone(),
            identity: auth.identity().clone(),
        },
    );
    let app_modes: Arc<ubbnode::session::mode::AppModes> =
        Arc::new(ubbnode::wiring::app_modes(&station, &engine, &stores, &services, &auth));

    // The router that hands each incoming session to its service.
    let router: Arc<dyn urf::transport::Router> = Arc::new(ubbnode::router::ServiceRouter::new(
        destinations,
        ubbnode::session::mode::Machinery {
            clock: urf::types::time::Clock::system(),
            maker: maker.clone(),
            app_modes: app_modes.clone(),
            sessions: sessions.clone(),
            node_id: my_id,
            max_data_wait: sc.station.max_data_wait,
        },
        auth.clone(),
        stores.messages.clone(),
        stores.mheard.clone(),
        services.chat.clone(),
    ));
    connector.listen(router.clone());
    let _daemon = sc.daemon.as_ref().map(|daemon| {
        let attached = urf::engine::Attached::attach(
            &daemon.address,
            urf::engine::Listeners::terminals(sc),
            monitor_tx.clone(),
            datagram_tx.clone(),
        );
        urf::transport::Connector::listen(&attached, router.clone());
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
    sc: &urf::config::Config,
    my_id: &station::Id,
    destinations: &urf::session::Destinations,
    monitor_tx: &tokio::sync::broadcast::Sender<urf::monitor::MonitorFrame>,
    datagram_tx: &tokio::sync::broadcast::Sender<urf::transport::Datagram>,
) -> Arc<dyn urf::transport::Connector> {
    match &sc.tnc {
        Some(engine) => {
            let listeners = urf::engine::Listeners::new(
                my_id,
                sc.netrom.as_ref().map(|netrom| &netrom.id),
                destinations,
            );
            let attached = urf::engine::Attached::attach(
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
    convers: Option<ubbnode::services::convers::Handle>,
    forward: ubbnode::forward::service::ForwardHandle,
}

fn spawn_engines(
    sc: &urf::config::Config,
    my_id: &station::Id,
    connector: &Arc<dyn urf::transport::Connector>,
    stores: &ubbnode::store::StoreHandles,
    cancel: &CancellationToken,
) -> Engines {
    // Chat engine task.
    let chat_config = ubbnode::chat::Config::from_station_config(sc, my_id);
    let chat = chat_config
        .enabled
        .then(|| chat::spawn_chat_task(chat_config, connector.clone(), cancel.child_token()));

    // The CONVERS conference, and the links to other hosts it keeps up.
    let convers = sc.services.as_ref().and_then(|s| s.convers.as_ref()).map(|convers| {
        ubbnode::services::convers::spawn(convers, my_id, connector, cancel.child_token())
    });

    // Forward engine task — spawned before the Maker so its handle is
    // available to SMTP, NNTP, the ISP gateway, and session modes.
    let forward_engine = ubbnode::mail::ForwardEngine::from_station_config(sc, *my_id);
    let hk_config = ubbnode::mail::HousekeepingConfig::from_station_config(sc);
    let maint_interval = sc.mail().and_then(|m| m.maint.as_ref()).map(|maint| maint.interval);
    let forward = ubbnode::forward::task::spawn_forward_task(
        ubbnode::forward::task::Setup {
            clock: urf::types::time::Clock::system(),
            engine: forward_engine,
            housekeeping: hk_config.unwrap_or_default(),
            stores: stores.clone(),
            autofwd: sc.mail().map(|mail| mail.autofwd.clone()).unwrap_or_default(),
            maint_interval,
            connector: connector.clone(),
            my_id: *my_id,
            wp_enabled: sc.mail().is_some_and(|mail| mail.wp_enabled),
            wp_broadcast_to: sc.mail().map(|mail| mail.wp_broadcast_to.clone()).unwrap_or_default(),
            rng: rand::make_rng(),
        },
        cancel.child_token(),
    );
    Engines { chat, convers, forward }
}

fn connect_aprs(sc: &urf::config::Config) -> Option<ubbnode::aprs::client::Client> {
    sc.aprs().and_then(|aprs| {
        match ubbnode::aprs::client::Client::connect(&aprs.address.to_string()) {
            Ok(client) => {
                log::info!("APRS daemon: {}", aprs.address);
                Some(client)
            }
            Err(e) => {
                log::error!("APRS daemon at {} is unreachable: {e}", aprs.address);
                None
            }
        }
    })
}

fn spawn_beacons(
    sc: &urf::config::Config,
    connector: &Arc<dyn urf::transport::Connector>,
    my_id: &station::Id,
    stores: &ubbnode::store::StoreHandles,
    cancel: &CancellationToken,
) {
    let trimming =
        sc.services.as_ref().and_then(|svc| svc.heard.as_ref()).cloned().unwrap_or_default();
    ubbnode::services::heard::spawn(&trimming, stores.mheard.clone(), cancel.child_token());

    if let Some(beacons) = sc.services.as_ref().map(|svc| svc.beacons.as_slice())
        && !beacons.is_empty()
    {
        let running =
            ubbnode::services::beacon::spawn(beacons, connector, my_id, &cancel.child_token());
        log::info!("{running} beacon(s) running");
    }
    if let Some(beacon) = sc.mail().and_then(|mail| mail.beacon.as_ref()) {
        ubbnode::mail::ui_beacon::spawn(
            beacon,
            connector.clone(),
            *my_id,
            stores.messages.clone(),
            cancel.child_token(),
        );
        log::info!("mail beacons every {}", urf::types::duration::friendly(beacon.every));
    }
}

fn presented(
    binding: &urf::config::services::TcpBinding,
    station: Option<&tls::TlsState>,
) -> anyhow::Result<Option<tls::TlsState>> {
    match &binding.tls {
        None => Ok(None),
        Some(urf::config::services::Tls::Own(own)) => {
            Ok(Some(tls::load_from_pem(&own.cert, &own.key).map_err(|e| {
                anyhow::anyhow!("TLS configuration error on {}: {e}", binding.addr)
            })?))
        }
        Some(urf::config::services::Tls::Station) => station.cloned().map(Some).ok_or_else(|| {
            anyhow::anyhow!("{}: tls asks for the station's certificate", binding.addr)
        }),
    }
}

async fn start_servers(
    sc: &urf::config::Config,
    w: &Wiring,
) -> anyhow::Result<Vec<tokio::task::JoinHandle<()>>> {
    let mut server_handles: Vec<tokio::task::JoinHandle<()>> = Vec::new();

    // A config that names no services gets the station defaults
    // (telnet, SSH, HTTP).
    let svc =
        sc.services.clone().unwrap_or_else(urf::config::services::ServicesConfig::station_defaults);

    let tls_for =
        |binding: &urf::config::services::TcpBinding| presented(binding, w.tls_state.as_ref());

    let mail = svc.bbs.as_ref();
    if let Some(cfg) = &svc.http {
        serve("HTTP", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            http::start_http_server(
                addr,
                http::HttpState {
                    clock: urf::types::time::Clock::system(),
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
            ubbnode::smtp::start_smtp_server(
                w.binding(addr, tls),
                w.auth.clone(),
                w.my_id,
                Some(w.forward.clone()),
                sc.isp.is_some(),
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.listeners.pop3.as_ref()) {
        serve("POP3", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            ubbnode::pop3::start_pop3_server(
                w.binding(addr, tls),
                w.auth.clone(),
                w.my_id,
                w.stores.messages.clone(),
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.listeners.nntp.as_ref()) {
        serve("NNTP", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            ubbnode::nntp::server::start_nntp_server(
                w.binding(addr, tls),
                w.auth.clone(),
                w.my_id,
                w.stores.messages.clone(),
                Some(w.forward.clone()),
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.listeners.imap.as_ref()) {
        serve("IMAP", &cfg.tcp, &tls_for, &mut server_handles, |addr, tls| {
            ubbnode::imap::server::start_imap_server(
                w.binding(addr, tls),
                w.auth.clone(),
                w.my_id,
                w.stores.messages.clone(),
            )
        })
        .await?;
    }
    if let Some(cfg) = mail.and_then(|m| m.listeners.ftp.as_ref()) {
        serve("FTP", &cfg.tcp, &tls_for, &mut server_handles, |addr, _tls| {
            ubbnode::ftp::start_ftp_server(
                addr,
                cfg.passive_ports,
                w.auth.clone(),
                w.my_id,
                w.stores.messages.clone(),
                w.cancel.clone(),
            )
        })
        .await?;
    }
    if let Some(cfg) = &svc.finger {
        serve("Finger", &cfg.tcp, &tls_for, &mut server_handles, |addr, _tls| {
            ubbnode::finger::start_finger_server(
                addr,
                ubbnode::finger::FingerState {
                    node_id: w.my_id,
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
            ubbnode::relay::start_relay_server(
                addr,
                cfg.fallback_to_relay,
                if cfg.authenticate {
                    ubbnode::relay::Login::Checked(w.auth.clone())
                } else {
                    ubbnode::relay::Login::Open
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
        server_handles.push(tokio::spawn(ubbnode::upnp::run(
            svc.clone(),
            w.my_id,
            w.cancel.child_token(),
        )));
    }
    Ok(server_handles)
}

async fn serve<F, Fut>(
    name: &str,
    bindings: &urf::config::services::Bindings,
    tls_for: &dyn Fn(&urf::config::services::TcpBinding) -> anyhow::Result<Option<tls::TlsState>>,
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
    sc: &urf::config::Config,
    operator: &urf::types::station::Callsign,
) -> anyhow::Result<()> {
    let path = urf::store::db_path(sc, "identity.db")?;
    let password = ask_password(&format!("password for {operator}: "))?;
    let store = identity::store::Handle::open(&path)?;
    identity::add_sysop(&store, &mut rand::rng(), &sc.station.password_hash, operator, &password)?;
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
