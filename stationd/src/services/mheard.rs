// SPDX-License-Identifier: ISC

//! The heard-stations updater: it feeds ubbnode's MHEARD store from
//! the monitor.

use urf::packet::{Heard, MonitorEvent};

// ── Heard stations ───────────────────────────────────────────────

pub fn spawn_mheard_updater(
    monitor_tx: &tokio::sync::broadcast::Sender<MonitorEvent>,
    mheard: urf::store::mheard::Handle,
    cancel: tokio_util::sync::CancellationToken,
) {
    urf::monitor::subscribe(monitor_tx, "heard-stations", cancel, ToHeard(mheard));
}

struct ToHeard(urf::store::mheard::Handle);

impl urf::monitor::Sink for ToHeard {
    async fn take(&mut self, event: MonitorEvent) -> urf::monitor::Flow {
        if let MonitorEvent::Heard(station) = &event
            && let Err(e) = self.0.update(&heard(station))
        {
            log::warn!("heard-stations store: {e}");
        }
        urf::monitor::Flow::Continue
    }
}

fn heard(station: &Heard) -> urf::types::mheard::Heard {
    urf::types::mheard::Heard {
        id: station.station,
        port: Some(station.port.clone()),
        mode: urf::types::mheard::Mode::Packet,
        timestamp: station.at,
        digis: station.via.iter().map(|hop| hop.id).collect(),
        frequency: None,
        locator: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::packet::Heard;
    use urf::types::ax25::Hop;
    use urf::types::station;

    fn id(call: &str) -> station::Id {
        station::Id::parse(call).unwrap()
    }

    #[test]
    fn a_station_heard_is_recorded_on_its_port_with_its_path() {
        let at = jiff::Timestamp::from_second(45296).unwrap();
        let event = Heard {
            port: urf::types::port::Name::parse("vhf0").unwrap(),
            at,
            station: id("W1AW"),
            via: vec![
                Hop { id: id("RELAY"), repeated: true },
                Hop { id: id("WIDE2-1"), repeated: false },
            ],
        };
        assert_eq!(
            heard(&event),
            urf::types::mheard::Heard {
                id: id("W1AW"),
                port: Some(urf::types::port::Name::parse("vhf0").unwrap()),
                mode: urf::types::mheard::Mode::Packet,
                timestamp: at,
                digis: vec![id("RELAY"), id("WIDE2-1")],
                frequency: None,
                locator: None,
            }
        );
    }
}
