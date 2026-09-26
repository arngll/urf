// SPDX-License-Identifier: MIT

//! Periodic UI beacons.

use std::sync::Arc;

use bytes::Bytes;
use tokio_util::sync::CancellationToken;

use crate::core::transport::Connector;
use crate::types::config::services::BeaconConfig;
use crate::types::station;

pub fn spawn(
    beacons: &[BeaconConfig],
    connector: &Arc<dyn Connector>,
    station: &station::Id,
    cancel: &CancellationToken,
) -> usize {
    for beacon in beacons {
        let src = beacon.from.clone().unwrap_or_else(|| station.clone());
        tokio::spawn(run(beacon.clone(), src, connector.clone(), cancel.child_token()));
    }
    beacons.len()
}

async fn run(
    beacon: BeaconConfig,
    src: station::Id,
    connector: Arc<dyn Connector>,
    cancel: CancellationToken,
) {
    let mut tick = tokio::time::interval(beacon.every);
    tick.tick().await;
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = tick.tick() => {}
        }
        let ports = crate::core::transport::sending_ports(&connector.ports(), &beacon.ports);
        if ports.is_empty() {
            log::debug!("beacon {}: no port to send on", beacon.name);
        }
        for port in &ports {
            let sent = connector
                .send_ui(
                    port,
                    src.clone(),
                    beacon.to.clone(),
                    &beacon.via,
                    Bytes::from(beacon.text.clone()),
                )
                .await;
            match sent {
                Ok(()) => log::debug!("beacon {} sent on port {port}", beacon.name),
                Err(e) => log::debug!("beacon {} on port {port}: {e}", beacon.name),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::transport::Unattached;
    use crate::types::port;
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
            ports: ports.iter().map(|p| (*p).into()).collect(),
            every: std::time::Duration::from_secs(1800),
            text: "KZ2X-1/N".into(),
        }
    }

    fn ports() -> BTreeMap<port::Num, crate::core::transport::Port> {
        let port = |num: u16, name: &str| {
            let num = port::Num::new(num).unwrap();
            (
                num,
                crate::core::transport::Port {
                    num,
                    name: name.into(),
                    station: None,
                    modem: "tw".to_owned(),
                    channel: name.to_owned(),
                },
            )
        };
        BTreeMap::from([port(1, "2m"), port(2, "aprs")])
    }

    #[test]
    fn a_beacon_goes_out_on_the_ports_it_names_that_the_engine_offers() {
        let names = |wanted: &[&str]| {
            let wanted: Vec<port::Name> = wanted.iter().map(|p| (*p).into()).collect();
            crate::core::transport::sending_ports(&ports(), &wanted)
        };
        assert_eq!(names(&["2m"]), vec![port::Name::from("2m")]);
        assert_eq!(names(&[]), vec![port::Name::from("2m"), port::Name::from("aprs")]);
        assert_eq!(names(&["70cm"]), Vec::<port::Name>::new());
    }

    #[tokio::test]
    async fn every_beacon_configured_is_started() {
        let started = spawn(
            &[beacon("ID", &["2m"]), beacon("WX", &["70cm"])],
            &(Arc::new(Unattached) as Arc<dyn Connector>),
            &id("KZ2X"),
            &CancellationToken::new(),
        );
        assert_eq!(started, 2);
    }
}
