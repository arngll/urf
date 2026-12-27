// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Duration;

use rand::SeedableRng;
use rand::rngs::StdRng;
use tokio_util::sync::CancellationToken;

use messagesd_client::forward::Handle;
use messagesd_client::forward::session::{CircuitLink, Link};
use rfmsgsfwd::Forward;
use testkit::simulation::{Parts, Simulated};
use urf::session::{Ringing, Router};
use userd_client::auth::AuthService;

use crate::session::mode::abtp::answering::{Answering, answer};

const CALL_EVERY: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(900);

fn programs(station: Simulated) -> Parts {
    let answerer = Answerer { forward: station.forward.clone(), auth: station.auth.clone() };
    let cancel = station.cancel.clone();
    tokio::spawn(async move { cancel.run_until_cancelled(call_partners(station)).await });
    Parts {
        answers: Arc::new(answerer),
        calls: Arc::new(messagesd::test_util::Started::default()),
    }
}

async fn call_partners(station: Simulated) {
    let Simulated { id, partners, packet, forward, clock, mut rng, .. } = station;
    let partners: Vec<_> = partners.into_iter().map(Arc::new).collect();
    loop {
        tokio::time::sleep(CALL_EVERY).await;
        for partner in &partners {
            if forward.tx_queue(&partner.id).await.unwrap().is_empty() {
                continue;
            }
            let call = Forward {
                station: id,
                partner: partner.clone(),
                packet: packet.clone(),
                messages: forward.clone(),
                now: clock.now(),
                rng: StdRng::from_rng(&mut rng),
            };
            call.run(CancellationToken::new()).await.unwrap();
        }
    }
}

struct Answerer {
    forward: Handle,
    auth: AuthService,
}

#[async_trait::async_trait]
impl Router for Answerer {
    async fn route(&self, call: Box<dyn Ringing>) {
        let Some(caller) = call.info().user else { return };
        let circuit = call.answer().await.unwrap().circuit;
        let mut link = CircuitLink::new(circuit, IDLE);
        let answering = Answering { forward: &self.forward, auth: &self.auth, remote: caller };
        answer(&answering, &mut link).await;
        link.close().await;
    }
}

mod tests;
