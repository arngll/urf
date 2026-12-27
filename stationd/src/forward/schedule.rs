// SPDX-License-Identifier: ISC

use std::sync::Arc;

use tokio::time::Duration;
use tokio_util::sync::CancellationToken;

use messagesd_client::forward::{Handle, HousekeepingResult};
use messagesd_client::hadr;
use urf::netrom::routing::{Tables, Word};
use urf::packetd::{Protocol, ProtocolError};
use urf::station;
use urf::time::Clock;
use urf_config::ForwardRemoteConfig;

use super::timers::Timers;
use crate::services::periodic::Ticks;

const TICK: Duration = Duration::from_secs(60);

pub(crate) struct Setup {
    pub(crate) forward: Handle,
    pub(crate) hadr: hadr::Handle,
    pub(crate) partners: Vec<ForwardRemoteConfig>,
    pub(crate) maint_interval: Option<Duration>,
    pub(crate) packet: Arc<Protocol>,
    pub(crate) clock: Clock,
}

pub(crate) fn spawn(setup: Setup, cancel: &CancellationToken) {
    let Setup { forward, hadr, partners, maint_interval, packet, clock } = setup;
    if let Some(interval) = maint_interval {
        tokio::spawn(housekeep(forward.clone(), Ticks::every(interval, cancel.clone())));
    }
    let mut ticks = Ticks::every(TICK, cancel.clone());
    let mut timers = Timers::new(partners);
    tokio::spawn(async move {
        while ticks.next().await {
            learn_hops(&packet, &hadr).await;
            run_queues(&forward, &timers.timer_tick(TICK, clock.now())).await;
        }
    });
}

async fn housekeep(forward: Handle, mut ticks: Ticks) {
    while ticks.next().await {
        match forward.run_housekeeping().await {
            Ok(HousekeepingResult { expired: 0, purged: 0, bids_removed: 0, .. }) => {}
            Ok(result) => log::info!("Housekeeping: {result}"),
            Err(e) => log::error!("Housekeeping: {e}"),
        }
    }
}

async fn run_queues(forward: &Handle, due: &[station::Id]) {
    if let Err(e) = forward.route_pending().await {
        log::error!("routing the messages that wait: {e}");
    }
    for remote in due {
        if let Err(e) = forward.run_queue(remote).await {
            log::error!("Forward[{remote}]: running its queue: {e}");
        }
    }
}

async fn learn_hops(packet: &Protocol, hadr: &hadr::Handle) {
    let tables = match packet.routes().await {
        Ok(tables) => tables,
        Err(ProtocolError::NotConfigured) => return,
        Err(e) => return log::warn!("the hops to the partners are not known now: {e}"),
    };
    if let Err(e) = record_hops(&tables, hadr).await {
        log::error!("recording the hops to the partners: {e}");
    }
}

async fn record_hops(tables: &Tables, hadr: &hadr::Handle) -> Result<(), messagesd_client::Error> {
    for destination in hadr.destinations().await? {
        for partner in &destination.partners {
            if let Some(hops) = hops_to(tables, &partner.id).filter(|hops| *hops != partner.hops) {
                hadr.update_hops(&destination.dst, &partner.id, hops).await?;
            }
        }
    }
    Ok(())
}

fn hops_to(tables: &Tables, remote: &station::Id) -> Option<u8> {
    let destination = tables.destinations.iter().find(|d| d.station == *remote)?;
    match destination.word {
        Word::Inp3 { hops, .. } => Some(hops),
        Word::Netrom { .. } => None,
    }
}
