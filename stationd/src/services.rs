// SPDX-License-Identifier: ISC

pub(crate) mod beacon;
pub(crate) mod heard;
pub(crate) mod mheard;
pub(crate) mod periodic;
pub(crate) mod ui_beacon;
pub(crate) mod wp_housekeeping;

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use stationd_session::station_socket::Directory;
use urf::monitor::wire::Event;
use urf::station;

use crate::forward::calls;
use crate::forward::calls::program::{self, Rfmsgsfwd};

pub(crate) struct Station<'a> {
    pub(crate) config: &'a urf_config::Config,
    pub(crate) packet: Arc<urf::packetd::Protocol>,
    pub(crate) users: &'a userd_client::Client,
    pub(crate) mheard: &'a crate::mheard::Handle,
    pub(crate) messagesd: &'a messagesd_client::Client,
    pub(crate) monitor: &'a broadcast::Sender<Event>,
    pub(crate) directory: &'a Directory,
    pub(crate) rfmsgsfwd: PathBuf,
}

fn forward(
    station: &Station<'_>,
    arriving: &CancellationToken,
    cancel: &CancellationToken,
) -> (messagesd_client::forward::Handle, Option<tokio::task::JoinHandle<()>>) {
    let sc = station.config;
    let maint_interval = sc.mail().and_then(|m| m.maint.as_ref()).map(|maint| maint.interval);
    let partners = sc.mail().map(|mail| mail.forward_remotes.clone()).unwrap_or_default();
    let forward = station.messagesd.forward();
    let clock = urf::time::Clock::system();
    let running = sc.mail().map(|mail| {
        let program = Rfmsgsfwd::new(program::Settings {
            path: station.rfmsgsfwd.clone(),
            station: sc.station.id,
            mail,
            directory: station.directory.clone(),
            packet: station.packet.clone(),
            telemetry: &sc.telemetry,
            longest: program::LONGEST,
        });
        calls::spawn(
            calls::Setup {
                forward: forward.clone(),
                partners: partners.iter().map(|partner| partner.id).collect(),
                program: Arc::new(program),
            },
            arriving.child_token(),
            cancel.child_token(),
        )
    });
    crate::forward::schedule::spawn(
        crate::forward::schedule::Setup {
            forward: forward.clone(),
            hadr: station.messagesd.hadr.clone(),
            partners,
            maint_interval,
            packet: station.packet.clone(),
            clock,
        },
        arriving,
    );
    (forward, running)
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
            urf::time::Clock::system().now(),
            cancel.child_token(),
        );
        log::info!("mail beacons every {}", urf::duration::friendly(beacon.every));
    }
}

pub(crate) fn start(
    station: &Station<'_>,
    arriving: &CancellationToken,
    cancel: &CancellationToken,
) -> Vec<tokio::task::JoinHandle<()>> {
    let sc = station.config;
    let my_id = sc.station.id;
    mheard::spawn_mheard_updater(station.monitor, station.mheard.clone(), cancel.child_token());
    let (forward, forwarding) = forward(station, arriving, cancel);
    beacons(station, &my_id, arriving);
    if sc.mail().is_some() {
        tokio::spawn(wp_housekeeping::run_timer(
            station.users.wp.clone(),
            urf::time::Clock::system(),
            cancel.child_token(),
        ));
    }
    let mut running: Vec<_> = forwarding.into_iter().collect();
    if let Some(isp) = &sc.isp {
        running.push(urf_isp::gateway::start_isp_gateway(
            isp.clone(),
            station.messagesd.messages.clone(),
            forward,
            cancel.clone(),
        ));
        log::info!("ISP gateway started");
    }
    running
}
