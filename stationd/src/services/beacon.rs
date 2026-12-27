// SPDX-License-Identifier: ISC

//! Periodic UI beacons.

use std::sync::Arc;

use bytes::Bytes;
use tokio_util::sync::CancellationToken;

use urf::port;
use urf::station;
use urf_config::services::BeaconConfig;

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
    let text = Bytes::from(beacon.text.clone());
    let ui = Ui {
        packet: &packet,
        what: format!("beacon {}", beacon.name),
        src,
        dst: beacon.to,
        via: &beacon.via,
        ports: &beacon.ports,
    };
    let mut ticks = super::periodic::Ticks::every(beacon.every, cancel);
    while ticks.next().await {
        for port in ui.offered_ports() {
            ui.send_on(&port, text.clone()).await;
        }
    }
}

pub(crate) struct Ui<'a> {
    pub(crate) packet: &'a urf::packetd::Protocol,
    pub(crate) what: String,
    pub(crate) src: station::Id,
    pub(crate) dst: station::Id,
    pub(crate) via: &'a [station::Id],
    pub(crate) ports: &'a [port::Name],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Sent,
    NotSent,
}

impl Ui<'_> {
    pub(crate) fn offered_ports(&self) -> Vec<port::Name> {
        let what = &self.what;
        let ports = urf::transport::sending_ports(&self.packet.ports(), self.ports);
        if self.ports.is_empty() && ports.is_empty() {
            log::warn!("{what} was not sent: packetd offers no port to send on");
        }
        for port in self.ports.iter().filter(|port| !ports.contains(port)) {
            log::warn!("{what} was not sent on port {port}: packetd offers no such port");
        }
        ports
    }

    pub(crate) async fn largest_frame(&self, port: &port::Name) -> Option<usize> {
        match self.packet.largest_frame(port).await {
            Ok(largest) => Some(largest),
            Err(e) => {
                log::warn!("{} was not sent on port {port}: {e}", self.what);
                None
            }
        }
    }

    pub(crate) async fn send_on(&self, port: &port::Name, payload: Bytes) -> Outcome {
        let what = &self.what;
        match self.packet.send_ui(port, self.src, self.dst, self.via, payload).await {
            Ok(()) => {
                log::debug!("{what} sent on port {port}");
                Outcome::Sent
            }
            Err(e) => {
                log::warn!("{what} was not sent on port {port}: {e}");
                Outcome::NotSent
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use urf::packetd::{Protocol, Scripted};
    use urf::telemetry::testing::{keep_warnings, warnings_about};
    use urf::transport::Port;

    fn id(s: &str) -> station::Id {
        s.parse().unwrap()
    }

    fn beacon(name: &str, ports: &[&str]) -> BeaconConfig {
        BeaconConfig {
            name: name.to_owned(),
            from: Some(id("KZ2X-1")),
            to: id("ID"),
            via: Vec::new(),
            ports: ports.iter().map(|p| p.parse::<urf::port::Name>().unwrap()).collect(),
            every: std::time::Duration::from_secs(1800),
            text: "KZ2X-1/N".into(),
        }
    }

    fn ports() -> BTreeMap<port::Num, urf::transport::Port> {
        let port = |num: u16, name: &str| {
            let num = port::Num::new(num).unwrap();
            (num, urf::transport::Port { num, name: name.parse::<urf::port::Name>().unwrap() })
        };
        BTreeMap::from([port(1, "2m"), port(2, "aprs"), port(3, "LOCAL")])
    }

    #[test]
    fn a_beacon_goes_out_on_the_ports_it_names_that_packetd_offers_or_on_all_but_the_loopback() {
        let names = |wanted: &[&str]| {
            let wanted: Vec<port::Name> =
                wanted.iter().map(|p| p.parse::<port::Name>().unwrap()).collect();
            urf::transport::sending_ports(&ports(), &wanted)
        };
        assert_eq!(names(&["2m"]), vec!["2m".parse::<port::Name>().unwrap()]);
        assert_eq!(
            names(&[]),
            vec!["2m".parse::<port::Name>().unwrap(), "aprs".parse::<port::Name>().unwrap()]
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

    async fn send_on(what: &str, wanted: &[&str], offered: BTreeMap<port::Num, Port>) {
        keep_warnings();
        let packet = Protocol::double(Scripted { ports: offered, ..Scripted::default() });
        let wanted: Vec<port::Name> =
            wanted.iter().map(|p| p.parse::<port::Name>().unwrap()).collect();
        let ui = ui(&packet, what, &wanted);
        for port in ui.offered_ports() {
            ui.send_on(&port, Bytes::from("KZ2X-1/N")).await;
        }
    }

    fn ui<'a>(packet: &'a Protocol, what: &str, ports: &'a [port::Name]) -> Ui<'a> {
        Ui { packet, what: what.to_owned(), src: id("KZ2X-1"), dst: id("ID"), via: &[], ports }
    }

    #[tokio::test]
    async fn a_warning_names_each_port_of_a_beacon_that_packetd_does_not_offer() {
        send_on("beacon MISNAMED", &["70cm", "23cm"], ports()).await;
        assert_eq!(
            warnings_about("beacon MISNAMED"),
            [
                "beacon MISNAMED was not sent on port 70cm: packetd offers no such port",
                "beacon MISNAMED was not sent on port 23cm: packetd offers no such port",
            ]
        );
    }

    #[tokio::test]
    async fn a_beacon_for_every_port_is_warned_of_when_packetd_offers_none() {
        send_on("beacon PORTLESS", &[], BTreeMap::new()).await;
        assert_eq!(
            warnings_about("beacon PORTLESS"),
            ["beacon PORTLESS was not sent: packetd offers no port to send on"]
        );
    }

    #[tokio::test]
    async fn a_warning_gives_the_reason_a_beacon_was_refused() {
        send_on("mail beacon to REFUSED", &["2m"], ports()).await;
        assert_eq!(
            warnings_about("mail beacon to REFUSED"),
            ["mail beacon to REFUSED was not sent on port 2m: no packetd configured"]
        );
    }

    #[tokio::test]
    async fn sending_says_whether_the_frame_was_sent() {
        let two_meters = "2m".parse::<port::Name>().unwrap();
        let taking =
            Protocol::double(Scripted { ui: Some(Box::new(|_| Ok(()))), ..Scripted::default() });
        let sent = ui(&taking, "beacon ID", &[]).send_on(&two_meters, Bytes::new()).await;
        assert_eq!(sent, Outcome::Sent);
        let refusing = Protocol::none();
        let sent = ui(&refusing, "beacon ID", &[]).send_on(&two_meters, Bytes::new()).await;
        assert_eq!(sent, Outcome::NotSent);
    }

    #[tokio::test]
    async fn a_warning_says_why_the_largest_frame_of_a_port_is_not_known() {
        keep_warnings();
        let packet = Protocol::none();
        let largest = ui(&packet, "beacon UNMEASURED", &[])
            .largest_frame(&"2m".parse::<port::Name>().unwrap())
            .await;
        assert_eq!(largest, None);
        assert_eq!(
            warnings_about("beacon UNMEASURED"),
            ["beacon UNMEASURED was not sent on port 2m: no packetd configured"]
        );
    }
}
