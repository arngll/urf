// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Duration;

use tonic::transport::server::Router;
use urf::station;
use urf::time::Clock;
use urf_config::MailConfig;

pub mod calls;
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

pub use routing::Gateway;
use store::Stores;

pub const ANSWER_WITHIN: Duration = Duration::from_secs(5);

pub struct Station {
    pub id: station::Id,
    pub mail: MailConfig,
    pub gateway: Option<Gateway>,
    pub users: userd_client::Client,
    pub sessions: userd_client::sessions::Sessions,
    pub clock: Clock,
    pub program: Arc<dyn calls::Program>,
}

pub struct Started {
    pub router: Router,
    pub programs: Programs,
}

pub struct Programs(forward::Handle);

impl Programs {
    pub async fn end(self) {
        if let Err(e) = self.0.end_calls().await {
            log::error!("the programs that forward are not ended: {e}");
        }
    }
}

pub fn start(stores: Stores, station: Station) -> std::io::Result<Started> {
    let clock = station.clock.clone();
    let forward = forward::start(forward::Setup::of(station, stores.clone()))?;
    let programs = Programs(forward.clone());
    Ok(Started { router: service::router(stores, clock, forward), programs })
}

pub fn router(stores: Stores, station: Station) -> std::io::Result<Router> {
    start(stores, station).map(|started| started.router)
}
