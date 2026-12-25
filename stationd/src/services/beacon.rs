// SPDX-License-Identifier: ISC

//! Periodic UI beacons.

use std::sync::Arc;

use bytes::Bytes;
use tokio_util::sync::CancellationToken;

use urf::config::services::BeaconConfig;
use urf::station;
use urf::types::port;

pub fn spawn(
    beacons: &[BeaconConfig],
    packet: &Arc<urf::packetd::Protocol>,
    station: &station::Id,
    cancel: &CancellationToken,
) -> usize {
    for beacon in beacons {
        let src = beacon.from.unwrap_or(*station);
        tokio::spawn(run(beacon.clone(), src, packet.clone(), cancel.child_token()));
    }
    beacons.len()
}

async fn run(
    beacon: BeaconConfig,
    src: station::Id,
    packet: Arc<urf::packetd::Protocol>,
    cancel: CancellationToken,
) {
    let what = format!("beacon {}", beacon.name);
    let text = Bytes::from(beacon.text.clone());
    let ui = Ui { src, dst: beacon.to, via: &beacon.via, ports: &beacon.ports };
    let mut ticks = super::periodic::Ticks::every(beacon.every, cancel);
    while ticks.next().await {
        send(&packet, &what, &ui, &text).await;
    }
}

pub(crate) struct Ui<'a> {
    pub(crate) src: station::Id,
    pub(crate) dst: station::Id,
    pub(crate) via: &'a [station::Id],
    pub(crate) ports: &'a [port::Name],
}

pub(crate) async fn send(
    packet: &urf::packetd::Protocol,
    what: &str,
    ui: &Ui<'_>,
    payload: &Bytes,
) {
    let ports = urf::transport::sending_ports(&packet.ports(), ui.ports);
    if ports.is_empty() {
        log::debug!("{what}: no port to send on");
    }
    for port in &ports {
        match packet.send_ui(port, ui.src, ui.dst, ui.via, payload.clone()).await {
            Ok(()) => log::debug!("{what} sent on port {port}"),
            Err(e) => log::debug!("{what} on port {port}: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn beacon(name: &str, ports: &[&str]) -> BeaconConfig {
        BeaconConfig {
            name: name.to_owned(),
            from: Some(id("KZ2X-1")),
            to: id("ID"),
            via: Vec::new(),
            ports: ports.iter().map(|p| urf::types::port::Name::parse(p).unwrap()).collect(),
            every: std::time::Duration::from_secs(1800),
            text: "KZ2X-1/N".into(),
        }
    }

    fn ports() -> BTreeMap<port::Num, urf::transport::Port> {
        let port = |num: u16, name: &str| {
            let num = port::Num::new(num).unwrap();
            (num, urf::transport::Port { num, name: urf::types::port::Name::parse(name).unwrap() })
        };
        BTreeMap::from([port(1, "2m"), port(2, "aprs"), port(3, "LOCAL")])
    }

    #[test]
    fn a_beacon_goes_out_on_the_ports_it_names_that_packetd_offers_or_on_all_but_the_loopback() {
        let names = |wanted: &[&str]| {
            let wanted: Vec<port::Name> =
                wanted.iter().map(|p| port::Name::parse(p).unwrap()).collect();
            urf::transport::sending_ports(&ports(), &wanted)
        };
        assert_eq!(names(&["2m"]), vec![port::Name::parse("2m").unwrap()]);
        assert_eq!(
            names(&[]),
            vec![port::Name::parse("2m").unwrap(), port::Name::parse("aprs").unwrap()]
        );
        assert_eq!(names(&["70cm"]), Vec::<port::Name>::new());
    }

    #[tokio::test]
    async fn every_beacon_configured_is_started() {
        let started = spawn(
            &[beacon("ID", &["2m"]), beacon("WX", &["70cm"])],
            &(Arc::new(urf::packetd::Protocol::none())),
            &id("KZ2X"),
            &CancellationToken::new(),
        );
        assert_eq!(started, 2);
    }
}
