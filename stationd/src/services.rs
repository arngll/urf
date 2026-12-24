// SPDX-License-Identifier: ISC

pub(crate) mod beacon;
pub(crate) mod heard;
pub(crate) mod mail_timer;
pub(crate) mod mheard;
pub(crate) mod periodic;

use std::sync::Arc;

use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use urf::types::station;
use urf::wire::monitor::Event;

pub(crate) struct Station<'a> {
    pub(crate) config: &'a urf::config::Config,
    pub(crate) packet: Arc<urf::packetd::Protocol>,
    pub(crate) users: &'a userd_client::Client,
    pub(crate) mheard: &'a urf::store::mheard::Handle,
    pub(crate) messagesd: &'a messagesd_client::Client,
    pub(crate) monitor: &'a broadcast::Sender<Event>,
}

fn forward(station: &Station<'_>, cancel: &CancellationToken) -> messagesd_client::forward::Handle {
    let sc = station.config;
    let maint_interval = sc.mail().and_then(|m| m.maint.as_ref()).map(|maint| maint.interval);
    let partners = sc.mail().map(|mail| mail.forward_remotes.clone()).unwrap_or_default();
    let forward = station.messagesd.forward(&partners);
    let clock = urf::types::time::Clock::system();
    crate::forward::calls::spawn(
        crate::forward::calls::Setup {
            forward: forward.clone(),
            partners: partners.clone(),
            packet: station.packet.clone(),
            my_id: sc.station.id,
            clock: clock.clone(),
            rng: rand::make_rng(),
        },
        cancel.child_token(),
    );
    crate::forward::schedule::spawn(
        crate::forward::schedule::Setup {
            forward: forward.clone(),
            hadr: station.messagesd.hadr.clone(),
            partners,
            maint_interval,
            packet: station.packet.clone(),
            clock,
        },
        cancel,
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
        crate::mail::ui_beacon::spawn(
            beacon,
            station.packet.clone(),
            *my_id,
            station.messagesd.messages.clone(),
            cancel.child_token(),
        );
        log::info!("mail beacons every {}", urf::types::duration::friendly(beacon.every));
    }
}

pub(crate) fn start(
    station: &Station<'_>,
    cancel: &CancellationToken,
) -> (messagesd_client::forward::Handle, Vec<tokio::task::JoinHandle<()>>) {
    let sc = station.config;
    let my_id = sc.station.id;
    mheard::spawn_mheard_updater(station.monitor, station.mheard.clone(), cancel.child_token());
    let forward = forward(station, cancel);
    beacons(station, &my_id, cancel);
    if sc.mail().is_some() {
        tokio::spawn(mail_timer::run_mail_timer(
            station.users.wp.clone(),
            urf::types::time::Clock::system(),
            cancel.child_token(),
        ));
    }
    let mut running = Vec::new();
    if let Some(isp) = &sc.isp {
        running.push(urf_isp::gateway::start_isp_gateway(
            isp.clone(),
            station.messagesd.messages.clone(),
            forward.clone(),
            cancel.clone(),
        ));
        log::info!("ISP gateway started");
    }
    (forward, running)
}
