// SPDX-License-Identifier: ISC

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;

use crate::calls::{Calls, Transmit};
use crate::session::Proven;
use crate::session::mode::convers::Entry;
use crate::session::mode::{Handles, MailHandles, Maker, Next, ServiceHandles, StationView};
use crate::terminal::{self, Terminal};
use chatd_client::conference::Conferences;
use urf::station;
use urf::stationd::heard;
use urf::stationd::lookup::Service;
use urf::stationd::station::Station;
use urf::stationd::variables::{
    AUTHENTICATED, CONFIG, HANDED, MAY_TRANSMIT, PROTOCOL, REMOTE_USER, SESSION,
};
use urf::transport::Called;
use urf::transport::Protocol;
use urf_config::services::{GatewayCall, Name};
use userd_client::auth::Roles;
use userd_client::sessions::{Number, Sessions};
use userd_client::unless_answered;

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
            [option, ..] if option.starts_with('-') => {
                anyhow::bail!("invalid option '{option}'")
            }
            _ => anyhow::bail!(
                "usage: ubbnode node|bbs|chat|convers|abtp|gateway NAME, run by stationd"
            ),
        }
    }

    fn terminal(&self) -> urf_term::Mode {
        match self {
            Self::Abtp => urf_term::Mode::Raw,
            Self::Node | Self::Bbs | Self::Chat | Self::Convers | Self::Gateway(_) => {
                urf_term::Mode::Cooked
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrival {
    Handed,
    Relayed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub id: station::Id,
    pub protocol: Protocol,
    pub arrival: Arrival,
    pub authenticated: bool,
    pub transmit: Transmit,
    pub config: PathBuf,
    pub session: Option<Number>,
}

impl Caller {
    pub fn from_environment() -> anyhow::Result<Self> {
        let named = |name: &str| std::env::var(name).with_context(|| format!("{name} is unset"));
        let user = named(REMOTE_USER)?;
        let protocol = named(PROTOCOL)?;
        let session = std::env::var(SESSION).ok();
        let is_true = |name: &str| std::env::var(name).is_ok_and(|value| value == "true");
        Ok(Self {
            id: user.parse::<station::Id>().map_err(|e| anyhow::anyhow!("{REMOTE_USER}: {e}"))?,
            protocol: protocol
                .parse()
                .map_err(|_| anyhow::anyhow!("{PROTOCOL} {protocol:?} names no protocol"))?,
            arrival: if is_true(HANDED) { Arrival::Handed } else { Arrival::Relayed },
            authenticated: is_true(AUTHENTICATED),
            transmit: match is_true(MAY_TRANSMIT) {
                true => Transmit::Proved,
                false => Transmit::Unproved,
            },
            config: PathBuf::from(named(CONFIG)?),
            session: session
                .map(|number| number.parse().with_context(|| format!("{SESSION} {number:?}")))
                .transpose()?,
        })
    }

    async fn proven(&self, auth: &userd_client::auth::AuthService) -> Proven {
        if !self.authenticated {
            return Proven::Nothing;
        }
        let described = unless_answered(self.id, auth.describe(self.id.operator())).await;
        Proven::Callsign(described.map_or(Roles::default(), |account| account.roles))
    }
}

fn gateway(config: &urf_config::Config, name: &Name) -> anyhow::Result<Next> {
    let gateway = config
        .services
        .as_ref()
        .and_then(|services| services.gateway.iter().find(|g| g.name == *name))
        .with_context(|| format!("no gateway {name} in the station configuration"))?;
    Ok(Next::Call(match &gateway.call {
        GatewayCall::Ax25 { port, dst, via } => {
            Called::Ax25 { port: Some(port.clone()), dst: *dst, via: via.clone() }
        }
        GatewayCall::Netrom { dst } => Called::Netrom { dst: *dst },
    }))
}

fn initial(mode: &Mode, config: &urf_config::Config) -> anyhow::Result<Next> {
    Ok(match mode {
        Mode::Node => Next::Node,
        Mode::Bbs => Next::Bbs,
        Mode::Chat => Next::Chat,
        Mode::Convers => Next::Convers,
        Mode::Abtp => Next::Abtp,
        Mode::Gateway(name) => return gateway(config, name),
    })
}

fn log_to(config: &urf_config::Config) -> Option<PathBuf> {
    if config.storage.in_memory() {
        return None;
    }
    let dir = &config.storage.dir;
    std::fs::create_dir_all(dir).ok()?;
    Some(dir.join("ubbnode.log"))
}

fn connect_aprs(config: &urf_config::Config) -> Option<aprsd_client::Client> {
    config.aprs().map(|aprs| aprsd_client::Client::connect(&aprs.address))
}

async fn conferences(
    config: &urf_config::Config,
    socket: &urf::stationd::Socket,
) -> Option<Conferences> {
    let services = config.services.as_ref()?;
    if services.chat.is_none() && services.convers.is_none() {
        return None;
    }
    match socket.lookup().find(Service::Chatd).await {
        Ok(chatd) => Some(Conferences::at(&chatd)),
        Err(e) => {
            log::warn!("cannot find chatd, so this session has no chat and no CONVERS: {e}");
            None
        }
    }
}

pub async fn run(mode: Mode, caller: Caller) -> anyhow::Result<()> {
    let invocation = urf_config::Invocation {
        command: urf_config::Command::Run,
        config_path: caller.config.display().to_string(),
        port_file: None,
    };
    let config: Arc<urf_config::Config> = Arc::from(invocation.load()?);
    let _telemetry = match log_to(&config) {
        Some(log) => Some(urf::telemetry::init_appending("ubbnode", &config.telemetry, &log)?),
        None => None,
    };
    let next = initial(&mode, &config)?;
    let sources =
        crate::calls::sources(caller.id, caller.transmit, &crate::calls::own_addresses(&config)?);
    let socket = urf::stationd::Socket::inherited().await?;

    let stationd = socket.lookup().find(Service::Stationd).await?;
    let mheard = heard::List::at(&stationd);
    let stats = Station::at(&stationd).stats().await;
    let stats =
        stats.inspect_err(|e| log::warn!("cannot learn when the station started: {e}")).ok();
    let userd = socket.lookup().find(Service::Userd).await?;
    let sessions = Sessions::at(&userd);
    let users = userd_client::Client::at(&userd);
    let messagesd = socket.lookup().find(Service::Messagesd).await?;
    let messagesd = messagesd_client::Client::at(&messagesd);
    let forward = messagesd.forward();

    let (monitor_tx, _) = tokio::sync::broadcast::channel(urf::monitor::MONITOR_BROADCAST_CAPACITY);
    let Terminal { tty, line, outbound, call, circuit, protocol, packet } = match caller.arrival {
        Arrival::Handed => terminal::handed(monitor_tx.clone()).await?,
        Arrival::Relayed => {
            terminal::relayed(&socket, mode.terminal(), caller.protocol, monitor_tx.clone()).await
        }
    };
    let packet = Arc::new(packet);
    let ended = tokio_util::sync::CancellationToken::new();

    let my_id = config.station.id;
    let seat = caller.session.map(|number| sessions.seat(number));
    if let Some(seat) = &seat {
        line.hears(seat.clone(), tty.writer(), ended.clone());
    }
    let calls = Calls::new(caller.id, sources, packet.clone(), seat.clone());
    let proven = caller.proven(&users.auth).await;
    let idle_limit = config.station.idle_limit;
    let state = crate::session::State::new(caller.id, proven, my_id, sessions.clone(), idle_limit)
        .called_over(caller.protocol)
        .seated(seat)
        .carried_by(outbound)
        .on_call(call)
        .on_circuit(circuit);

    let station = StationView {
        my_id,
        my_alias: config.node_alias().cloned(),
        config: config.clone(),
        started: stats.map(|stats| stats.started),
    };
    let mail = MailHandles {
        clock: urf::time::Clock::system(),
        messages: messagesd.messages.clone(),
        profiles: users.profiles.clone(),
        forward,
        auth: users.auth.clone(),
    };
    let handles = Handles { packet, sessions, monitor_tx, calls, mail };
    let services = ServiceHandles {
        aprs: connect_aprs(&config),
        bbs_config: crate::bbs::BbsConfig::from_station_config(&config),
        conferences: conferences(&config, &socket).await,
    };
    let maker = Maker::new(handles.clone());
    let app_modes = Arc::new(crate::wiring::app_modes(
        &station,
        &handles,
        &users,
        &messagesd,
        &mheard,
        &services,
        Entry::of(&next),
    ));
    log::info!("{} by {protocol}: {mode:?}", caller.id);
    let mut session = crate::session::Session::new(tty, state, maker, app_modes, next);
    line.carry(session.run()).await;
    ended.cancel();
    line.hang_up(&session.tty, &mut session.state).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::port;
    use urf::station::testing::id;
    use urf::telemetry::testing::{keep_warnings, warnings_about};

    const GATEWAYS: &str = r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    gateway "RMS" {
        call ax25 "GB7XYZ-10" port="hf0" via="RELAY,WIDE1-1"
        address ax25 "N7LEM-10"
    }
    gateway "DX" {
        call netrom "W9DX-3"
        address ax25 "N7LEM-11"
    }
}
"#;

    fn first(name: &str) -> anyhow::Result<Next> {
        let config = urf_config::testing::parse(GATEWAYS).unwrap();
        initial(&Mode::Gateway(Name::parse(name).unwrap()), &config)
    }

    fn kept_in(storage: &str) -> urf_config::Config {
        let kdl =
            format!("station {{ id \"N7LEM\"; storage \"{storage}\"; sockets \"/run/urf\" }}\n");
        urf_config::testing::parse(&kdl).unwrap()
    }

    #[test]
    fn the_log_is_in_the_stations_storage_and_a_station_in_memory_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("data");
        let log = log_to(&kept_in(storage.to_str().unwrap()));
        assert_eq!(log, Some(storage.join("ubbnode.log")));
        assert_eq!(log_to(&kept_in(":memory:")), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_is_not_the_sysop_when_userd_does_not_say_so_within_five_seconds() {
        keep_warnings();
        let (users, _asked) = userd::test_util::client_withholding(&["Describe"]);
        let caller = Caller {
            id: id("G4KLX-7"),
            protocol: Protocol::Telnet,
            arrival: Arrival::Relayed,
            authenticated: true,
            transmit: Transmit::Proved,
            config: PathBuf::new(),
            session: None,
        };
        let asked = tokio::time::Instant::now();
        assert_eq!(caller.proven(&users.auth).await, Proven::Callsign(Roles::default()));
        assert_eq!(asked.elapsed(), std::time::Duration::from_secs(5));
        assert_eq!(
            warnings_about("G4KLX-7"),
            ["G4KLX-7 cannot be checked: userd did not answer within 5s"]
        );
    }

    #[test]
    fn a_gateway_over_ax25_starts_with_a_call_on_its_port_through_its_digipeaters() {
        assert_eq!(
            first("RMS").unwrap(),
            Next::Call(Called::Ax25 {
                port: Some("hf0".parse::<port::Name>().unwrap()),
                dst: id("GB7XYZ-10"),
                via: vec![id("RELAY"), id("WIDE1-1")],
            })
        );
    }

    #[test]
    fn a_gateway_over_netrom_starts_with_a_call_to_its_node() {
        assert_eq!(first("DX").unwrap(), Next::Call(Called::Netrom { dst: id("W9DX-3") }));
    }
}
