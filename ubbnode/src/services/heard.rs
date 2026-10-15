// SPDX-License-Identifier: ISC

//! Trimming the heard list.

use tokio_util::sync::CancellationToken;

use crate::store::mheard;
use urf::config::services::HeardConfig;

pub fn spawn(config: &HeardConfig, heard: mheard::Handle, cancel: CancellationToken) {
    let every = config.every;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.tick().await;
        loop {
            tokio::select! {
                () = cancel.cancelled() => return,
                _ = tick.tick() => {}
            }
            match heard.trim() {
                Ok(0) => {}
                Ok(gone) => log::debug!("heard: {gone} station(s) forgotten"),
                Err(e) => log::warn!("heard: {e}"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::mheard as heard_types;
    use urf::types::station;

    fn heard_on(call: &str, at: i64) -> heard_types::Heard {
        heard_types::Heard {
            id: station::Id::parse(call).unwrap(),
            port: Some(urf::types::port::Name::parse("vhf0").unwrap()),
            mode: heard_types::Mode::Packet,
            timestamp: jiff::Timestamp::from_second(at).unwrap(),
            digis: Vec::new(),
            frequency: None,
            locator: None,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_stations_past_what_the_list_keeps_are_forgotten_in_time() {
        let store = mheard::Handle::open(std::path::Path::new(":memory:"), 3).unwrap();
        for (at, call) in ["AA1AA", "BB2BB", "CC3CC", "DD4DD", "EE5EE"].iter().enumerate() {
            store.update(&heard_on(call, 1000 + at as i64)).unwrap();
        }
        assert_eq!(store.count().unwrap(), 5, "a station heard is written, not weighed");

        let config = HeardConfig { keep: 3, every: std::time::Duration::from_secs(300) };
        spawn(&config, store.clone(), CancellationToken::new());
        tokio::time::sleep(std::time::Duration::from_secs(301)).await;

        assert_eq!(store.count().unwrap(), 3, "and the oldest are forgotten on the tick");
        assert_eq!(
            store.all_entries().unwrap().first().map(|e| e.id.to_string()),
            Some("EE5EE".to_owned())
        );
    }
}
