// SPDX-License-Identifier: ISC

use std::path::PathBuf;
use std::time::Duration;

use tonic::transport::server::Router;
use urf::config::MailConfig;
use urf::types::station;
use urf::types::time::Clock;

pub mod config;
pub mod forward;
pub mod store;

mod delivery;
mod filters;
mod forwarding;
mod housekeeping;
mod r_line;
mod routing;
mod service;
mod sysop;
mod wp;

#[cfg(any(test, feature = "test-util"))]
pub mod test_util;

use delivery::Rules;
use store::Stores;

pub const USERD_WITHIN: Duration = Duration::from_secs(5);

pub struct Station {
    pub id: station::Id,
    pub mail: Option<MailConfig>,
    pub packet_logs: Option<PathBuf>,
    pub isp_gateway: bool,
    pub users: userd_client::Client,
    pub clock: Clock,
}

pub fn router(stores: Stores, station: Station) -> std::io::Result<Router> {
    let taking = service::Taking {
        store: stores.messages.clone(),
        rules: station
            .mail
            .as_ref()
            .map(|mail| Rules::of(mail, &station.id))
            .unwrap_or_default()
            .into(),
        isp_gateway: station.isp_gateway,
        clock: station.clock.clone(),
    };
    let forward = forward::start(forward::Setup::of(station, stores.clone()))?;
    Ok(service::router(stores, taking, forward))
}
