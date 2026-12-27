// SPDX-License-Identifier: ISC

use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::{BoxFuture, FutureExt};
use rand::SeedableRng;
use rand::rngs::StdRng;
use tokio_util::sync::CancellationToken;

use messagesd::calls::{Ended, Program};
use messagesd_client::forward::Handle;
use rfmsgsfwd::Forward;
use urf::packetd::Protocol;
use urf::station;
use urf::time::Clock;
use urf_config::ForwardRemoteConfig;

pub(crate) struct InProcess {
    pub(crate) station: station::Id,
    pub(crate) partners: Vec<ForwardRemoteConfig>,
    pub(crate) packet: Arc<Protocol>,
    pub(crate) messages: Handle,
    pub(crate) clock: Clock,
    pub(crate) rng: Mutex<StdRng>,
}

#[async_trait::async_trait]
impl Program for InProcess {
    async fn start(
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
            match forward.run(stopping).await {
                Ok(()) => Ended::OutcomeTold,
                Err(_) => Ended::OutcomeUntold,
            }
        };
        Ok(running.boxed())
    }
}
