// SPDX-License-Identifier: ISC

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use tonic::transport::Server;

use internet_utils::programs;
use internet_utils::session;
use internet_utils::station_socket::Directory;
use urf::config::Config;
use urf::mail::BbsConfig;
use urf::monitor::{MONITOR_LOG_CAPACITY, MonitorLog, spawn_monitor_log};
use urf::packetd::Protocol;
use urf::service::Service;
use urf::stationd::lookup;
use urf::stationd::variables::CONFIG;
use urf::time::Clock;
use webd::connections::{Certificates, Connections, MOST};
use webd::terminal::Node;
use webd::{HttpState, Station};

const MONITOR: usize = 64;
const GRACE: Duration = Duration::from_secs(5);
const FINISH: Duration = Duration::from_secs(1);

fn beside(program: &str) -> anyhow::Result<PathBuf> {
    let programs = programs::directory().context("cannot find webd's own program")?;
    Ok(programs.join(program))
}

fn packetd(directory: &Directory, log: &MonitorLog, stopping: &CancellationToken) -> Protocol {
    let Some(address) = directory.get(lookup::Service::Packetd) else { return Protocol::none() };
    let (monitor, _) = broadcast::channel(MONITOR);
    spawn_monitor_log(log.clone(), &monitor, stopping.child_token());
    Protocol::attach(address, monitor)
}

fn aprs(config: &Config) -> Option<aprsd_client::Client> {
    let aprs = config.aprs()?;
    log::info!("APRS daemon: {}", aprs.address);
    Some(aprsd_client::Client::connect(&aprs.address))
}

async fn state(
    service: &Service,
    config_path: PathBuf,
    config: Arc<Config>,
    stopping: &CancellationToken,
) -> anyhow::Result<HttpState> {
    let directory = Directory::found_by(&service.station.lookup())
        .await
        .context("cannot find the station's services")?;
    let started_at =
        service.station.started().await.context("cannot learn when the station started")?;
    let userd = directory.get(lookup::Service::Userd).context("the station runs no userd")?;
    let sessions = userd_client::sessions::Sessions::at(userd);
    let messagesd =
        directory.get(lookup::Service::Messagesd).context("the station runs no messagesd")?;
    let messagesd = messagesd_client::Client::at(messagesd);
    let partners = config.mail().map_or(&[][..], |mail| &mail.forward_remotes);
    let chat = config.services.as_ref().and_then(|services| services.chat.as_ref());
    let monitor_log = MonitorLog::new(MONITOR_LOG_CAPACITY);
    Ok(HttpState {
        clock: Clock::system(),
        packetd: Arc::new(packetd(&directory, &monitor_log, stopping)),
        sessions: sessions.clone(),
        users: userd_client::Client::at(userd),
        mheard: urf::store::mheard::Handle::open_in(
            &config.storage.sqlite_data_dir,
            config.heard().map(|heard| heard.keep),
        )?,
        forward: Some(messagesd.forward(partners)),
        messagesd,
        aprs: aprs(&config),
        bbs: BbsConfig::from_station_config(&config),
        chat: chat
            .and_then(|_| directory.get(lookup::Service::Chatd))
            .map(chatd_client::conference::Conferences::at),
        node: Node {
            server: session::Server::new(config_path, sessions, directory, GRACE),
            ubbnode: beside("ubbnode")?,
        },
        station: Station {
            my_id: config.station.id,
            my_alias: config.node_alias().copied(),
            config,
            monitor_log,
            started_at,
        },
    })
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let service =
        Service::started("webd").await.context("webd is a service that stationd starts")?;
    let config_path = std::env::var_os(CONFIG).with_context(|| format!("{CONFIG} is unset"))?;
    let config_path = PathBuf::from(config_path);
    let config: Arc<Config> = urf::config::load(&config_path)?.into();
    let certificates = Certificates::load(&config)?;
    let stopping = CancellationToken::new();
    let state = state(&service, config_path, config, &stopping).await?;
    let server = state.node.server.clone();
    let connections = Connections::new(service.passed()?, certificates, MOST);
    let mut serving = tokio::spawn(webd::serve(state, connections, stopping.clone()));
    log::info!("webd is up");
    service.serve(Server::builder().add_routes(tonic::service::Routes::default())).await?;
    stopping.cancel();
    let finished = async {
        server.end_callers().await;
        (&mut serving).await
    };
    if let Ok(served) = tokio::time::timeout(FINISH, finished).await {
        served??;
    }
    Ok(())
}
