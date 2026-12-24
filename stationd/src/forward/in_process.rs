// SPDX-License-Identifier: ISC

use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::{BoxFuture, FutureExt};
use rand::SeedableRng;
use rand::rngs::StdRng;
use tokio_util::sync::CancellationToken;

use messagesd_client::forward::Handle;
use rfmsgsfwd::Forward;
use stationd::forwards::{Ended, Program};
use urf::config::ForwardRemoteConfig;
use urf::packetd::Protocol;
use urf::types::station;
use urf::types::time::Clock;

pub(crate) struct InProcess {
    pub(crate) station: station::Id,
    pub(crate) partners: Vec<ForwardRemoteConfig>,
    pub(crate) packet: Arc<Protocol>,
    pub(crate) messages: Handle,
    pub(crate) clock: Clock,
    pub(crate) rng: Mutex<StdRng>,
}

impl Program for InProcess {
    fn start(
        &self,
        partner: &station::Id,
        stopping: CancellationToken,
    ) -> std::io::Result<BoxFuture<'static, Ended>> {
        let partner = self.partners.iter().find(|described| described.id == *partner);
        let partner = partner.ok_or(std::io::ErrorKind::NotFound)?;
        let mut rng = self.rng.lock().unwrap_or_else(PoisonError::into_inner);
        let forward = Forward {
            station: self.station,
            partner: Arc::new(partner.clone()),
            packet: self.packet.clone(),
            messages: self.messages.clone(),
            now: self.clock.now(),
            rng: StdRng::from_rng(&mut *rng),
        };
        let running = async move {
            match stopping.run_until_cancelled(forward.run()).await {
                Some(Ok(())) => Ended::OutcomeTold,
                Some(Err(_)) | None => Ended::OutcomeUntold,
            }
        };
        Ok(running.boxed())
    }
}
