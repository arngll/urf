// SPDX-License-Identifier: ISC

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;

use messagesd_client::forward::Handle;
use messagesd_client::forward::session::CircuitLink;
use testkit::simulation::{Forwarding, Simulated};
use urf::circuit::{Circuit, Received};
use urf::session::{Ringing, Router};
use urf::station;

use crate::forward::{calls, in_process, schedule};

fn forwarding(seed: u64) -> Forwarding {
    [Forwarding::Fbb, Forwarding::B1, Forwarding::B2][usize::try_from(seed % 3).unwrap_or(0)]
}

fn programs(station: Simulated) -> Arc<dyn Router> {
    let Simulated { id, partners, packet, forward, hadr, clock, rng, cancel, .. } = station;
    let program = in_process::InProcess {
        station: id,
        partners: partners.clone(),
        packet: packet.clone(),
        messages: forward.clone(),
        clock: clock.clone(),
        rng: Mutex::new(rng),
    };
    calls::spawn(
        calls::Setup {
            forward: forward.clone(),
            partners: partners.iter().map(|partner| partner.id).collect::<HashSet<_>>(),
            program: Arc::new(program),
        },
        cancel.child_token(),
        cancel.child_token(),
    );
    schedule::spawn(
        schedule::Setup {
            forward: forward.clone(),
            hadr,
            partners,
            maint_interval: None,
            packet,
            clock,
        },
        &cancel,
    );
    Arc::new(Answerer { me: id, forward })
}

const IDLE: Duration = Duration::from_secs(900);
const SID_WAIT: Duration = Duration::from_secs(120);

struct Answerer {
    me: station::Id,
    forward: Handle,
}

impl Answerer {
    async fn bbs(&self, caller: station::Id, mut circuit: Circuit) {
        let Ok(Some(offer)) = self.forward.offer(&caller).await else {
            circuit.disconnect();
            return;
        };
        let greeting =
            format!("{}\rWelcome to the BBS, {caller}.\r{} BBS>\r", offer.sid.line(), self.me);
        if circuit.send(Bytes::from(greeting)).await.is_err() {
            return;
        }
        let Some(theirs) = their_sid(&mut circuit).await else {
            circuit.disconnect();
            return;
        };
        let answered = messagesd_client::forward::session::answer(
            &self.forward,
            &caller,
            &mut CircuitLink::new(circuit, IDLE),
            Some(offer),
            &theirs,
        )
        .await;
        if let Err(e) = answered {
            log::info!("BBS {caller}: forwarding session failed: {e}");
        }
    }
}

async fn their_sid(circuit: &mut Circuit) -> Option<urf_forward::fbb::sid::SidFlags> {
    let mut heard = Vec::new();
    loop {
        while let Some(line) = urf_forward::fbb::take_line(&mut heard) {
            if let Some(sid) = urf_forward::fbb::sid::parse_sid(line.text()) {
                return Some(sid);
            }
        }
        match tokio::time::timeout(SID_WAIT, circuit.recv()).await {
            Ok(Received::Data(data)) => heard.extend_from_slice(&data),
            Ok(Received::Terminal(_)) => {}
            _ => return None,
        }
    }
}

#[async_trait::async_trait]
impl Router for Answerer {
    async fn route(&self, call: Box<dyn Ringing>) {
        let Some(caller) = call.info().user else { return };
        let circuit = call.answer().await.unwrap().circuit;
        self.bbs(caller, circuit).await;
    }
}

mod tests;
