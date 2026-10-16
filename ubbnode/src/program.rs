// SPDX-License-Identifier: ISC

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;

use crate::session::Proven;
use crate::session::mode::{EngineHandles, MailHandles, Maker, Next, StationView};
use urf::config::services::{GatewayCall, Name};
use urf::station::Protocol;
use urf::transport::Endpoint;
use urf::types::station;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Node,
    Bbs,
    Chat,
    Convers,
    Abtp,
    Gateway(Name),
}

impl Mode {
    pub fn parse(args: &[String]) -> anyhow::Result<Self> {
        match args {
            [mode] if mode == "node" => Ok(Self::Node),
            [mode] if mode == "bbs" => Ok(Self::Bbs),
            [mode] if mode == "chat" => Ok(Self::Chat),
            [mode] if mode == "convers" => Ok(Self::Convers),
            [mode] if mode == "abtp" => Ok(Self::Abtp),
            [mode, name] if mode == "gateway" => {
                Ok(Self::Gateway(Name::parse(name).map_err(|e| anyhow::anyhow!("{e}"))?))
            }
            _ => anyhow::bail!(
                "usage: ubbnode node|bbs|chat|convers|abtp|gateway NAME, run by stationd"
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub id: station::Id,
    pub protocol: Protocol,
    pub authenticated: bool,
    pub config: PathBuf,
}

impl Caller {
    pub fn from_environment() -> anyhow::Result<Self> {
        let named = |name: &str| std::env::var(name).with_context(|| format!("{name} is unset"));
        let user = named("URF_REMOTE_USER")?;
        let protocol = named("URF_PROTOCOL")?;
        Ok(Self {
            id: station::Id::parse(&user).map_err(|e| anyhow::anyhow!("URF_REMOTE_USER: {e}"))?,
            protocol: protocol
                .parse()
                .map_err(|_| anyhow::anyhow!("URF_PROTOCOL {protocol:?} names no protocol"))?,
            authenticated: std::env::var("URF_AUTHENTICATED").is_ok_and(|v| v == "true"),
            config: PathBuf::from(named("URF_CONFIG")?),
        })
    }

    fn over_the_air(&self) -> bool {
        matches!(self.protocol, Protocol::Ax25 | Protocol::NetRom | Protocol::Rose)
    }

    fn origin(&self) -> urf::sessions::Origin {
        use urf::transport::Protocol as Wire;
        match self.protocol {
            Protocol::Ax25 => urf::sessions::Origin::Circuit(Wire::Ax25),
            Protocol::NetRom => urf::sessions::Origin::Circuit(Wire::Netrom),
            Protocol::Rose => urf::sessions::Origin::Circuit(Wire::Rose),
            Protocol::Telnet => urf::sessions::Origin::Circuit(Wire::Telnet),
            Protocol::Ssh => urf::sessions::Origin::Circuit(Wire::Ssh),
            Protocol::Http => urf::sessions::Origin::Terminal,
        }
    }

    fn proven(&self, auth: &urf::auth::AuthService) -> Proven {
        match (self.authenticated, self.over_the_air()) {
            (true, _) if auth.is_sysop(self.id.operator()) => Proven::Sysop,
            (true, _) => Proven::Callsign,
            (false, true) => Proven::Nothing,
            (false, false) => Proven::ListeningOnly,
        }
    }
}

fn gateway(config: &urf::config::Config, name: &Name, caller: station::Id) -> anyhow::Result<Next> {
    let gateway = config
        .services
        .as_ref()
        .and_then(|services| services.gateway.iter().find(|g| g.name == *name))
        .with_context(|| format!("no gateway {name} in the station configuration"))?;
    Ok(Next::Call(match &gateway.call {
        GatewayCall::Ax25 { port, dst, via } => {
            Endpoint::Ax25 { port: Some(port.clone()), dst: *dst, via: via.clone(), src: caller }
        }
        GatewayCall::Netrom { dst } => Endpoint::Netrom { dst: *dst, user: caller },
    }))
}

fn initial(mode: &Mode, config: &urf::config::Config, caller: station::Id) -> anyhow::Result<Next> {
    Ok(match mode {
        Mode::Node => Next::Node,
        Mode::Bbs => Next::Bbs,
        Mode::Chat => Next::Chat,
        Mode::Convers => Next::ConversAddress,
        Mode::Abtp => Next::Abtp,
        Mode::Gateway(name) => return gateway(config, name, caller),
    })
}

fn log_to(config: &urf::config::Config) -> Option<PathBuf> {
    if config.storage.in_memory() {
        return None;
    }
    let dir = &config.storage.data_dir;
    std::fs::create_dir_all(dir).ok()?;
    Some(dir.join("ubbnode.log"))
}

fn packetd(
    config: &urf::config::Config,
    monitor: &tokio::sync::broadcast::Sender<urf::monitor::MonitorFrame>,
    calls: urf::station::call::Calls,
) -> urf::packet::Protocol {
    let reading = match &config.tnc {
        Some(tnc) => urf::packet::Protocol::attach(
            &tnc.address,
            urf::packet::Listeners::default(),
            None,
            monitor.clone(),
        ),
        None => urf::packet::Protocol::none(),
    };
    reading.calling_through(calls)
}

fn connect_aprs(config: &urf::config::Config) -> Option<urf::aprs::client::Client> {
    let aprs = config.aprs()?;
    urf::aprs::client::Client::connect(&aprs.address.to_string())
        .map_err(|e| log::warn!("aprsd at {} is unreachable: {e}", aprs.address))
        .ok()
}

pub async fn run(mode: Mode, caller: Caller) -> anyhow::Result<()> {
    let invocation = urf::config::Invocation {
        command: urf::config::Command::Run,
        config_path: caller.config.display().to_string(),
        reader: urf::config::schema::Owner::Either,
    };
    let config: Arc<urf::config::Config> = Arc::from(invocation.load()?);
    let _telemetry = match log_to(&config) {
        Some(log) => Some(urf::telemetry::init_appending("ubbnode", &config.telemetry, &log)?),
        None => None,
    };
    let next = initial(&mode, &config, caller.id)?;
    let socket = urf::station::Socket::inherited().await?;
    let tty = urf::tty::remote::spawn(tokio::io::stdin(), tokio::io::stdout(), socket.tty());

    let identities =
        urf::identity::store::Handle::open(&urf::store::db_path(&config, "identity.db")?)?;
    let stores = urf::store::open_stores(&config)?;
    let identity = urf::identity::Local::new(identities);
    let auth = urf::auth::AuthService::new(urf::auth::Config::from(config.as_ref()), identity);
    let forward = urf::station::forward::spawn(socket.channel(), config.clone());

    let (monitor_tx, _) = tokio::sync::broadcast::channel(urf::monitor::MONITOR_BROADCAST_CAPACITY);
    let packet = Arc::new(packetd(&config, &monitor_tx, socket.calls()));
    let monitor_log = urf::monitor::MonitorLog::new(urf::monitor::MONITOR_LOG_CAPACITY);
    let ended = tokio_util::sync::CancellationToken::new();
    urf::monitor::spawn_monitor_log(monitor_log.clone(), &monitor_tx, ended.child_token());

    let my_id = config.station.id;
    let sessions = urf::sessions::Sessions::new();
    let record = urf::sessions::SessionRecord::new(
        caller.id,
        my_id,
        caller.origin(),
        std::time::Instant::now(),
    );
    let key = sessions.insert(record);
    sessions.tell_through(key, Arc::new(tty.writer()));
    let state =
        crate::session::State::from_key(caller.id, caller.proven(&auth), my_id, key, &sessions);

    let station = StationView {
        my_id,
        my_alias: config.node_alias().cloned(),
        config: config.clone(),
        monitor_log,
        started_at: jiff::Timestamp::now(),
    };
    let engine = EngineHandles {
        packet,
        sessions,
        monitor_tx,
        capture: urf::monitor::Capture::default(),
        station: Some(socket.sessions()),
    };
    let services = crate::services::ServiceHandles {
        forward: Some(forward.clone()),
        aprs: connect_aprs(&config),
        bbs_config: urf::mail::BbsConfig::from_station_config(&config),
        ..crate::services::ServiceHandles::default()
    };
    let maker = Maker::with_mail(
        engine.clone(),
        MailHandles {
            clock: urf::types::time::Clock::system(),
            messages: stores.messages.clone(),
            profiles: stores.profiles.clone(),
            forward,
            identity: auth.identity().clone(),
        },
    );
    let app_modes =
        Arc::new(crate::wiring::app_modes(&station, &engine, &stores, &services, &auth));
    log::info!("{} by {}: {mode:?}", caller.id, caller.protocol);
    let mut session = crate::session::Session::new(tty, state, maker, app_modes, next);
    session.run().await;
    let _ = session.tty.flush().await;
    ended.cancel();
    Ok(())
}
