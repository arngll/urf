// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use tokio::time::Duration;

use urf::config::ForwardRemoteConfig;
use urf::types::station;

#[cfg(test)]
mod tests;

struct Timed {
    config: ForwardRemoteConfig,
    /// Countdown timer (decremented each tick, fires at 0).
    timer: Duration,
}

pub(crate) struct Timers(Vec<Timed>);

impl Timers {
    pub(crate) fn new(partners: Vec<ForwardRemoteConfig>) -> Self {
        let timed = |config: ForwardRemoteConfig| Timed {
            timer: config.fwd_interval.unwrap_or_default(),
            config,
        };
        Self(partners.into_iter().map(timed).collect())
    }

    /// Subtract `elapsed` from each remote's timer, and return the
    /// remotes that are due for a session.
    pub(crate) fn timer_tick(&mut self, elapsed: Duration, now: Timestamp) -> Vec<station::Id> {
        let mut ready = Vec::new();
        for partner in &mut self.0 {
            let config = &partner.config;
            if !config.enabled {
                continue;
            }
            let Some(interval) = config.fwd_interval else { continue };
            if partner.timer > elapsed {
                partner.timer -= elapsed;
                continue;
            }
            partner.timer = interval;
            let in_band =
                config.fwd_times.is_empty() || config.fwd_times.iter().any(|b| b.admits(now));
            if in_band {
                ready.push(config.id);
            }
        }
        ready
    }
}
