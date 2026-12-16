// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use packet_api::v1::arngll::arngll_server::ArngllServer;
use packet_api::v1::ax25::ax25_server::Ax25Server;
use packet_api::v1::netrom::netrom_server::NetromServer;
use packet_api::v1::packet_server::PacketServer;
use packet_api::v1::rose::rose_server::RoseServer;
use packet_api::v1::station_server::StationServer;
use tonic::transport::server::Router;
use tonic_health::pb::health_server::{Health, HealthServer};
use tracing::{info, warn};
use urf::listen::Listen;

use super::service::{KEEPALIVE, STREAM_WINDOW, Service, Timers};
use crate::acks::{Timer, Tokio};
use crate::stack::Stack;
use crate::switch;

const KEEPALIVE_ANSWER: Duration = Duration::from_secs(10);

pub(super) fn server(service: &Service) -> Router {
    tonic::transport::Server::builder()
        .initial_stream_window_size(STREAM_WINDOW)
        .http2_keepalive_interval(Some(KEEPALIVE))
        .http2_keepalive_timeout(Some(KEEPALIVE_ANSWER))
        .add_service(PacketServer::new(service.clone()))
        .add_service(StationServer::new(service.clone()))
        .add_service(Ax25Server::new(service.clone()))
        .add_service(NetromServer::new(service.clone()))
        .add_service(RoseServer::new(service.clone()))
        .add_service(ArngllServer::new(service.clone()))
}

pub(crate) fn serve(
    runtime: &tokio::runtime::Handle,
    listen: &Listen,
    switch: switch::Handle,
    stack: Arc<Stack>,
    health: HealthServer<impl Health>,
) -> anyhow::Result<Listen> {
    let timer: Arc<dyn Timer> = Arc::new(Tokio);
    let timers = Timers {
        grace: Arc::clone(&timer),
        answer: Arc::clone(&timer),
        retention: Arc::clone(&timer),
        ack: timer,
    };
    let service = {
        let _runtime = runtime.enter();
        Service::start(switch, stack, timers).context("no random numbers for descriptors")?
    };
    let server = server(&service).add_service(health);
    let bound = runtime.block_on(urf::listen::bind(listen))?;
    let at = bound.at()?;
    let serving = at.to_string();
    runtime.spawn(async move {
        info!(at = %serving, "serving packet.v1");
        if let Err(e) = urf::listen::serve(bound.incoming(), server).await {
            warn!(error = %e, "packet server stopped");
        }
    });
    Ok(at)
}
