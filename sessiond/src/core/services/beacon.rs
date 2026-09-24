// SPDX-License-Identifier: MIT

//! Periodic UI beacons.

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use tokio_util::sync::CancellationToken;

use crate::core::transport::Connector;
use crate::types::config::services::BeaconConfig;
use crate::types::{port, station};

pub fn spawn(
    beacons: &[BeaconConfig],
    connector: &Arc<dyn Connector>,
    station: &station::Id,
    offered: &BTreeMap<port::Num, crate::core::transport::Port>,
    cancel: &CancellationToken,
) -> usize {
    let mut running = 0;
    for beacon in beacons {
        let on: Vec<port::Name> = if beacon.ports.is_empty() {
            offered.values().map(|port| port.name.clone()).collect()
        } else {
            beacon
                .ports
                .iter()
                .filter(|name| {
                    if crate::core::transport::numbered(offered, name).is_some() {
                        true
                    } else {
                        log::warn!(
                            "beacon {}: this engine offers no port named {name:?}",
                            beacon.name
                        );
                        false
                    }
                })
                .cloned()
                .collect()
        };
        if on.is_empty() {
            log::warn!("beacon {}: no port to send on", beacon.name);
            continue;
        }
        let src = beacon.from.clone().unwrap_or_else(|| station.clone());
        tokio::spawn(run(beacon.clone(), src, on, connector.clone(), cancel.child_token()));
        running += 1;
    }
    running
}

async fn run(
    beacon: BeaconConfig,
    src: station::Id,
    ports: Vec<port::Name>,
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

    #[tokio::test]
    async fn a_beacon_naming_a_port_the_station_has_is_started() {
        let started = spawn(
            &[beacon("ID", &["2m"])],
            &(Arc::new(Unattached) as Arc<dyn Connector>),
            &id("KZ2X"),
            &ports(),
            &CancellationToken::new(),
        );
        assert_eq!(started, 1);
    }

    #[tokio::test]
    async fn a_beacon_naming_no_port_goes_out_on_every_port() {
        let started = spawn(
            &[beacon("ID", &[])],
            &(Arc::new(Unattached) as Arc<dyn Connector>),
            &id("KZ2X"),
            &ports(),
            &CancellationToken::new(),
        );
        assert_eq!(started, 1);
    }

    #[tokio::test]
    async fn a_beacon_naming_only_a_port_that_is_not_there_does_not_run() {
        let started = spawn(
            &[beacon("ID", &["70cm"])],
            &(Arc::new(Unattached) as Arc<dyn Connector>),
            &id("KZ2X"),
            &ports(),
            &CancellationToken::new(),
        );
        assert_eq!(started, 0, "a beacon with nowhere to send is not a beacon");
    }
}
