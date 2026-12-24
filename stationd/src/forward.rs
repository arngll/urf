// SPDX-License-Identifier: ISC

pub(crate) mod abtp;
pub(crate) mod calls;
pub(crate) mod schedule;
pub(crate) mod session;
mod timers;

#[cfg(test)]
mod tests;

use messagesd_client::forward::Handle;
use messagesd_client::forward::session::Ledger;
use urf::circuit::Circuit;
use urf::transport::Endpoint;
use urf::types::station;
use urf_forward::session::TxEntry;

async fn dial(
    packet: &urf::packetd::Protocol,
    fwd: &Handle,
    remote: &station::Id,
    endpoint: Endpoint,
) -> Option<(Circuit, Vec<TxEntry>, Ledger)> {
    let dst = endpoint.to_string();
    let tx_queue = match fwd.tx_queue(remote).await {
        Ok(tx_queue) => tx_queue,
        Err(e) => {
            log::error!("Forward[{remote}]: what to send {dst}: {e}");
            return None;
        }
    };
    let ledger = Ledger::open(&tx_queue);
    log::info!("Forward[{remote}]: connecting to {dst} ({} messages queued)", tx_queue.len());
    match packet.connect(endpoint).await {
        Ok(established) => {
            log::info!("Forward[{remote}]: connected to {dst}");
            Some((established.circuit, tx_queue, ledger))
        }
        Err(e) => {
            log::warn!("Forward[{remote}]: connect to {dst} failed: {e}");
            ledger.close(fwd, remote, false).await;
            None
        }
    }
}

async fn disconnect(
    circuit: Circuit,
    ledger: Ledger,
    fwd: &Handle,
    remote: &station::Id,
    complete: bool,
) {
    circuit.disconnect();
    ledger.close(fwd, remote, complete).await;
}
