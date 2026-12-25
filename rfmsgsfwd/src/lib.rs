// SPDX-License-Identifier: ISC

mod abtp;
pub mod given;
mod script;
mod session;

use std::sync::Arc;

use jiff::Timestamp;
use rand::rngs::StdRng;

use messagesd_client::forward::Handle;
use messagesd_client::forward::session::Completion;
use messagesd_client::forward::session::Ledger;
use urf::circuit::Circuit;
use urf::packetd::Protocol;
use urf::station;
use urf::transport::{Called, Endpoint};
use urf_config::{ForwardRemoteConfig, ForwardVia};
use urf_forward::abtp::handshake::Caller;
use urf_forward::session::TxEntry;

use script::{Script, parse_script};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("asking messagesd what to send: {0}")]
    Queue(#[from] messagesd_client::forward::Error),
    #[error("the connect script calls {call:?}: {why}")]
    FirstCall { call: String, why: station::Error },
}

pub struct Forward {
    pub station: station::Id,
    pub partner: Arc<ForwardRemoteConfig>,
    pub packet: Arc<Protocol>,
    pub messages: Handle,
    pub now: Timestamp,
    pub rng: StdRng,
}

impl Forward {
    pub async fn run(self) -> Result<(), Error> {
        let Self { station, partner, packet, messages, now, mut rng } = self;
        let remote = partner.id;
        if let Some(abtp) = &partner.abtp {
            let endpoint = endpoint(&partner.via, abtp.id.unwrap_or(remote), &station);
            let caller = Caller::new(&mut rng, &station, abtp.password.as_str());
            let call = abtp::Call { remote, endpoint, caller };
            return Ok(abtp::run_abtp_session(packet, messages, call).await?);
        }
        let endpoint = endpoint(&partner.via, first_call(&partner)?, &station);
        Ok(session::run_forward_session(packet, messages, endpoint, partner, now).await?)
    }
}

fn first_call(partner: &ForwardRemoteConfig) -> Result<station::Id, Error> {
    let remote = partner.id;
    // If the connect script starts by calling a station, call that
    // one instead of the remote.
    let script = Script::new(parse_script(&partner.connect_script));
    let Some(first_call) = script.first_connect_call() else { return Ok(remote) };
    let id = station::Id::parse(first_call)
        .map_err(|why| Error::FirstCall { call: first_call.to_owned(), why })?;
    log::info!("Forward[{remote}]: script overrides L4 target: {remote} → {id}");
    Ok(id)
}

/// The endpoint at which to call a partner, as its configuration
/// describes it.  A BBS on the same channel is reached over an AX.25
/// link, and one that the network knows a route to is reached over a
/// NET/ROM circuit.
fn endpoint(via: &ForwardVia, dst: station::Id, my_id: &station::Id) -> Endpoint {
    let called = match via.clone() {
        ForwardVia::Netrom => Called::Netrom { dst },
        ForwardVia::Ax25 { port, via } => Called::Ax25 { port: Some(port), dst, via },
    };
    Endpoint { called, src: *my_id }
}

async fn dial(
    packet: &Protocol,
    fwd: &Handle,
    remote: &station::Id,
    endpoint: Endpoint,
) -> Result<Option<(Circuit, Vec<TxEntry>, Ledger)>, messagesd_client::forward::Error> {
    let dst = endpoint.to_string();
    let tx_queue = fwd.tx_queue(remote).await?;
    let ledger = Ledger::open(&tx_queue);
    log::info!("Forward[{remote}]: connecting to {dst} ({} messages queued)", tx_queue.len());
    match packet.connect(endpoint).await {
        Ok(established) => {
            log::info!("Forward[{remote}]: connected to {dst}");
            Ok(Some((established.circuit, tx_queue, ledger)))
        }
        Err(e) => {
            log::warn!("Forward[{remote}]: connect to {dst} failed: {e}");
            ledger.close(fwd, remote, Completion::Incomplete).await;
            Ok(None)
        }
    }
}

async fn disconnect(
    circuit: Circuit,
    ledger: Ledger,
    fwd: &Handle,
    remote: &station::Id,
    completion: Completion,
) {
    circuit.hang_up().await;
    ledger.close(fwd, remote, completion).await;
}

#[cfg(test)]
mod tests;
