// SPDX-License-Identifier: ISC

pub(crate) mod beacon;
pub(crate) mod heard;
pub(crate) mod mheard;
pub(crate) mod periodic;
pub(crate) mod ui_beacon;
pub(crate) mod wp_housekeeping;

use std::sync::Arc;

use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use urf::monitor::wire::Event;
use urf::station;

pub(crate) struct Station<'a> {
    pub(crate) config: &'a urf_config::Config,
    pub(crate) packet: Arc<urf::packetd::Protocol>,
    pub(crate) users: &'a userd_client::Client,
    pub(crate) mheard: &'a crate::mheard::Handle,
    pub(crate) messagesd: &'a messagesd_client::Client,
    pub(crate) monitor: &'a broadcast::Sender<Event>,
}

fn forward(
    station: &Station<'_>,
    arriving: &CancellationToken,
) -> messagesd_client::forward::Handle {
    let sc = station.config;
    let forward = station.messagesd.forward();
    crate::forward::schedule::spawn(
        crate::forward::schedule::Setup {
            forward: forward.clone(),
            hadr: station.messagesd.hadr.clone(),
            partners: sc.mail().map(|mail| mail.forward_remotes.clone()).unwrap_or_default(),
            maint_interval: sc.mail().and_then(|m| m.maint.as_ref()).map(|maint| maint.interval),
            packet: station.packet.clone(),
            clock: urf::time::Clock::system(),
        },
        arriving,
    );
    forward
}

fn beacons(station: &Station<'_>, my_id: &station::Id, cancel: &CancellationToken) {
    let sc = station.config;
    let trimming =
        sc.services.as_ref().and_then(|svc| svc.heard.as_ref()).cloned().unwrap_or_default();
    heard::spawn(&trimming, station.mheard.clone(), cancel.child_token());
    if let Some(beacons) = sc.services.as_ref().map(|svc| svc.beacons.as_slice())
        && !beacons.is_empty()
    {
        let running = beacon::spawn(beacons, &station.packet, my_id, &cancel.child_token());
        log::info!("{running} beacon(s) running");
    }
    if let Some(beacon) = sc.mail().and_then(|mail| mail.beacon.as_ref()) {
        ui_beacon::spawn(
            beacon,
            station.packet.clone(),
            *my_id,
            station.messagesd.messages.clone(),
            cancel.child_token(),
        );
        log::info!("mail beacons every {}", urf::duration::friendly(beacon.every));
    }
}

pub(crate) fn start(
    station: &Station<'_>,
    arriving: &CancellationToken,
    cancel: &CancellationToken,
) -> Option<tokio::task::JoinHandle<()>> {
    let sc = station.config;
    let my_id = sc.station.id;
    mheard::spawn_mheard_updater(station.monitor, station.mheard.clone(), cancel.child_token());
    let forward = forward(station, arriving);
    beacons(station, &my_id, arriving);
    if sc.mail().is_some() {
        tokio::spawn(wp_housekeeping::run_timer(
            station.users.wp.clone(),
            urf::time::Clock::system(),
            cancel.child_token(),
        ));
    }
    sc.isp.as_ref().map(|isp| {
        log::info!("ISP gateway started");
        urf_isp::gateway::start_isp_gateway(
            isp.clone(),
            sc.mail_charset(),
            station.messagesd.messages.clone(),
            forward,
            cancel.clone(),
        )
    })
}
