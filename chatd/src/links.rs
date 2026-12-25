// SPDX-License-Identifier: ISC

use std::os::fd::OwnedFd;

use tokio::sync::broadcast;
use urf::handover::Record;
use urf::packetd::handed::Call;
use urf::service::passing::Passed;

use crate::Conferences;
use chatd_client::conference::Conference;

const MONITOR: usize = 16;

pub async fn answer(conferences: Conferences, mut passed: Passed) {
    while let Some(Record { number, connection }) = passed.next().await {
        match Conference::try_from(number) {
            Ok(conference) if conferences.has(conference) => {
                tokio::spawn(link(conferences.clone(), conference, connection));
            }
            Ok(conference) => {
                log::warn!("rejecting a call from a {conference:?} link: that is not configured");
            }
            Err(e) => log::warn!("rejecting a call from a link: {e}"),
        }
    }
}

async fn link(conferences: Conferences, conference: Conference, connection: OwnedFd) {
    let (monitor, _) = broadcast::channel(MONITOR);
    let Call { info, circuit, over, protocol: _protocol, paclen: _ } =
        match Call::answer(connection, monitor).await {
            Ok(call) => call,
            Err(e) => {
                log::warn!("cannot answer a {conference:?} link's call: {e}");
                return;
            }
        };
    let Some(caller) = info.caller() else {
        log::warn!("{} called {}: no AX.25 address to link to", info.remote, info.local);
        circuit.disconnect();
        return;
    };
    log::info!("{caller} called {}: a {conference:?} link", info.local);
    if let Err(circuit) = conferences.answer(conference, &caller, circuit).await {
        log::warn!("{caller} called {}: {conference:?} has no link to it", info.local);
        circuit.disconnect();
    }
    over.cancelled().await;
}

#[cfg(test)]
mod tests;
