//! Per-link thread state.
//!
//! Each AX.25 data-link connection runs in its own OS thread.
//! The thread receives frames from the switch dispatcher and
//! drives the link state machine, timer store, and transmit path.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use protocol::ax25::Frame;
use protocol::ax25::link::Link;
use protocol::ax25::state::{Disconnected, LinkContext, TimerId};

use crate::switch::{LinkKey, LinkParams, SwitchHandle};

/// Per-link thread state.
pub(crate) struct LinkThread {
    /// Link key: (remote, local) station IDs.
    key: LinkKey,
    /// Which port this link lives on (for transmit routing).
    port_name: String,
    /// AX.25 link state machine.
    link: Link,
    /// Link context (params, RTT estimator, version override).
    ctx: LinkContext,
    /// Receive frames from the switch/port dispatcher.
    frame_rx: crossbeam_channel::Receiver<Frame>,
    /// Shared switch handle for transmitting and management.
    switch: SwitchHandle,
    /// Timer store: (deadline, seq) -> TimerId.
    /// Single-link, so no LinkKey needed in the value.
    timers: BTreeMap<(Instant, u64), TimerId>,
    /// Monotonic counter for timer insertion order.
    timer_seq: u64,
    /// Last time user data was received (kill timer tracking).
    last_data: Option<Instant>,
    /// Kill timer duration (0 = disabled).
    kill_timeout: Duration,
}

impl LinkThread {
    /// Construct a new link thread for a single AX.25 connection.
    ///
    /// The `key` is (remote, local) — `LinkContext` takes (local, remote).
    pub(crate) fn new(
        key: LinkKey,
        port_name: String,
        frame_rx: crossbeam_channel::Receiver<Frame>,
        link_params: LinkParams,
        switch: SwitchHandle,
    ) -> Self {
        let ctx = LinkContext::new(key.1, key.0, link_params.params, link_params.baud_rate)
            .with_version_override(link_params.version_override);

        Self {
            key,
            port_name,
            link: Link::Disconnected(Disconnected),
            ctx,
            frame_rx,
            switch,
            timers: BTreeMap::new(),
            timer_seq: 0,
            last_data: None,
            kill_timeout: link_params.kill_timeout,
        }
    }

    /// The port this link is associated with.
    pub(crate) fn port_name(&self) -> &str {
        &self.port_name
    }

    /// The (remote, local) key identifying this link.
    pub(crate) fn key(&self) -> &LinkKey {
        &self.key
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use protocol::ax25::VersionOverride;
    use protocol::ax25::state::NegotiatedParams;
    use protocol::station;

    use super::*;
    use crate::switch::LinkParams;

    fn test_id(call: &str) -> station::Id {
        station::Id::try_from(call).unwrap()
    }

    #[test]
    fn link_thread_construction() {
        let (mgmt_tx, _mgmt_rx) = crossbeam_channel::bounded(16);
        let ports = Arc::new(BTreeMap::new());
        let switch = SwitchHandle::new(ports, mgmt_tx);
        let (_frame_tx, frame_rx) = crossbeam_channel::bounded(16);
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        let link_params = LinkParams {
            params: NegotiatedParams::from_config(
                4,
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
            ),
            baud_rate: 1200,
            kill_timeout: Duration::from_secs(600),
            version_override: VersionOverride::Auto,
        };

        let lt = LinkThread::new(key, "vhf".into(), frame_rx, link_params, switch);

        assert_eq!(lt.port_name(), "vhf");
        assert_eq!(*lt.key(), key);
    }
}
