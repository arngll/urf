// SPDX-License-Identifier: ISC

//! The heard-stations updater: it feeds ubbnode's MHEARD store from
//! the monitor.

use urf::monitor::{Decoder, MonitorFrame};

use urf::events::Direction;

// ── Heard stations ───────────────────────────────────────────────

pub fn spawn_mheard_updater(
    monitor_tx: &tokio::sync::broadcast::Sender<MonitorFrame>,
    mheard: urf::store::mheard::Handle,
    cancel: tokio_util::sync::CancellationToken,
) {
    urf::monitor::subscribe(
        monitor_tx,
        "heard-stations",
        cancel,
        ToHeard(mheard, Decoder::default()),
    );
}

struct ToHeard(urf::store::mheard::Handle, Decoder);

impl urf::monitor::Sink for ToHeard {
    async fn take(&mut self, frame: MonitorFrame) -> urf::monitor::Flow {
        if let Some(heard) = heard(&mut self.1, &frame)
            && let Err(e) = self.0.update(&heard)
        {
            log::warn!("heard-stations store: {e}");
        }
        urf::monitor::Flow::Continue
    }
}

fn heard(decoder: &mut Decoder, frame: &MonitorFrame) -> Option<urf::types::mheard::Heard> {
    if frame.direction != Direction::Rx {
        return None;
    }
    let decoded = decoder.decode(frame)?;
    let digis = decoded.digis.iter().map(|hop| hop.id).collect();
    Some(urf::types::mheard::Heard {
        id: decoded.src,
        port: Some(frame.port.clone()),
        mode: urf::types::mheard::Mode::Packet,
        timestamp: frame.timestamp,
        digis,
        frequency: None,
        locator: None,
    })
}
