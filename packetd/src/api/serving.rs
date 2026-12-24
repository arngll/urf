// SPDX-License-Identifier: ISC

use std::io;
use std::time::Duration;

use packet_api::v1::arngll::arngll_server::ArngllServer;
use packet_api::v1::ax25::ax25_server::Ax25Server;
use packet_api::v1::control_server::ControlServer;
use packet_api::v1::netrom::netrom_server::NetromServer;
use packet_api::v1::packet_server::PacketServer;
use packet_api::v1::rose::rose_server::RoseServer;
use packet_api::v1::station_server::StationServer;
use tonic::transport::Server;
use tonic::transport::server::Router;
use tonic_health::pb::health_server::HealthServer;
use tonic_health::server::{HealthReporter, HealthService};
use tracing::{info, warn};
use urf::dial::SocketPath;
use urf::listen::Listen;

use super::service::{KEEPALIVE, STREAM_WINDOW, Service};

const KEEPALIVE_ANSWER: Duration = Duration::from_secs(10);

fn server() -> Server {
    Server::builder()
        .initial_stream_window_size(STREAM_WINDOW)
        .http2_keepalive_interval(Some(KEEPALIVE))
        .http2_keepalive_timeout(Some(KEEPALIVE_ANSWER))
}

pub(super) fn clients(service: &Service, health: HealthReporter) -> Router {
    server()
        .add_service(PacketServer::new(service.clone()))
        .add_service(StationServer::new(service.clone()))
        .add_service(Ax25Server::new(service.clone()))
        .add_service(NetromServer::new(service.clone()))
        .add_service(RoseServer::new(service.clone()))
        .add_service(ArngllServer::new(service.clone()))
        .add_service(HealthServer::new(HealthService::from_health_reporter(health)))
}

pub(crate) async fn serve_control(service: &Service, at: &SocketPath) -> io::Result<()> {
    let bound = urf::listen::bind(&Listen::Unix(at.path().to_owned())).await?;
    let control = server()
        .add_service(ControlServer::new(service.clone()))
        .add_service(StationServer::new(service.clone()));
    info!(%at, "serving the control interface");
    tokio::spawn(async move {
        if let Err(e) = urf::listen::serve(bound.incoming(), control).await {
            warn!(error = %e, "the control socket stopped");
        }
    });
    Ok(())
}
