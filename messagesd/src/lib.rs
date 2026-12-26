// SPDX-License-Identifier: ISC

use std::path::PathBuf;
use std::time::Duration;

use tonic::transport::server::Router;
use urf::station;
use urf::time::Clock;
use urf_config::MailConfig;

pub mod config;
pub mod store;

mod delivery;
mod filters;
mod forward;
mod forwarding;
mod housekeeping;
mod r_line;
mod routing;
mod service;
mod status;
mod sysop;
mod traffic;
mod wp;

#[cfg(any(test, feature = "test-util"))]
pub mod test_util;

use service::Taking;
use store::Stores;

pub const USERD_WITHIN: Duration = Duration::from_secs(5);

pub struct Station {
    pub id: station::Id,
    pub mail: Option<MailConfig>,
    pub packet_logs: Option<PathBuf>,
    pub isp_gateway: bool,
    pub users: userd_client::Client,
    pub sessions: userd_client::sessions::Sessions,
    pub clock: Clock,
}

pub fn router(stores: Stores, station: Station) -> std::io::Result<Router> {
    let taking = Taking::of(&station, &stores);
    let forward = forward::start(forward::Setup::of(station, stores.clone()))?;
    Ok(service::router(stores, taking, forward))
}
