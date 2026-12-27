// SPDX-License-Identifier: ISC

mod abtp;
pub mod given;
mod script;
mod session;

use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use rand::rngs::StdRng;
use tokio_util::sync::CancellationToken;

use messagesd_client::forward::Handle;
use messagesd_client::forward::session::CircuitLink;
use messagesd_client::forward::session::Completion;
use messagesd_client::forward::session::Ledger;
use messagesd_client::forward::session::Link;
use messagesd_client::forward::session::finish;
use urf::packetd::Protocol;
use urf::station;
use urf::transport::{Called, Endpoint};
use urf_config::{ForwardRemoteConfig, ForwardVia};
use urf_forward::abtp::handshake::Caller;
use urf_forward::fbb::BBS_IDLE_TIME;

use script::{Script, parse_script};

const TELL_WITHIN: Duration = Duration::from_secs(2);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("asking messagesd what to send: {0}")]
    Queue(#[from] messagesd_client::Error),
    #[error("the connect script calls {call:?}: {why}")]
    FirstCall { call: String, why: station::Error },
    #[error("stopped before the forward was over, and messagesd could not be told everything")]
    Stopped,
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
    pub async fn run(self, stopping: CancellationToken) -> Result<(), Error> {
        let Self { station, partner, packet, messages, now, mut rng } = self;
        let remote = &partner.id;
        let dst = match &partner.abtp {
            Some(abtp) => abtp.id.unwrap_or(*remote),
            None => first_call(&partner)?,
        };
        let endpoint = endpoint(&partner.via, dst, &station);
        let dst = endpoint.to_string();
        let tx_queue = messages.tx_queue(remote).await?;
        let mut ledger = Ledger::open(&tx_queue);
        log::info!("Forward[{remote}]: connecting to {dst} ({} messages queued)", tx_queue.len());
        let connecting = stopping.run_until_cancelled(packet.connect(endpoint));
        let Some(connected) = connecting.await else {
            log::info!("Forward[{remote}]: stopping; no longer connecting to {dst}");
            return tell_stopped(&messages, remote, ledger).await;
        };
        let circuit = match connected {
            Ok(established) => established.circuit,
            Err(e) => {
                log::warn!("Forward[{remote}]: connect to {dst} failed: {e}");
                if let Err(e) = ledger.close(&messages, remote, Completion::Incomplete).await {
                    log::warn!("Forward[{remote}]: telling messagesd that it failed: {e}");
                }
                return Ok(());
            }
        };
        log::info!("Forward[{remote}]: connected to {dst}");

        let idle = if partner.abtp.is_some() { abtp::ANSWER_WAIT } else { BBS_IDLE_TIME };
        let mut link = CircuitLink::new(circuit, idle);
        let session = async {
            match &partner.abtp {
                Some(abtp) => {
                    let caller = Caller::new(&mut rng, &station, abtp.password.as_str());
                    abtp::session(&messages, remote, caller, tx_queue, &mut link, &mut ledger)
                        .await
                        .map_err(anyhow::Error::from)
                }
                None => session::session(
                    &messages,
                    &partner,
                    tx_queue,
                    &mut link,
                    &mut ledger,
                    &packet,
                    now,
                )
                .await
                .map_err(anyhow::Error::from),
            }
        };
        let Some(outcome) = stopping.run_until_cancelled(session).await else {
            log::info!("Forward[{remote}]: stopping; disconnecting from {dst}");
            link.close().await;
            let told = tell_stopped(&messages, remote, ledger).await;
            link.hang_up().await;
            return told;
        };
        match finish(&messages, remote, &mut link, ledger, outcome).await {
            Ok(_) => log::info!("Forward[{remote}]: session with {dst} complete"),
            Err(e) => log::warn!("Forward[{remote}]: session with {dst} failed: {e}"),
        }
        link.hang_up().await;
        Ok(())
    }
}

async fn tell_stopped(
    messages: &Handle,
    remote: &station::Id,
    ledger: Ledger,
) -> Result<(), Error> {
    let telling = ledger.close(messages, remote, Completion::Incomplete);
    match tokio::time::timeout(TELL_WITHIN, telling).await {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(e)) => log::warn!("Forward[{remote}]: telling messagesd that it stopped: {e}"),
        Err(_) => log::warn!("Forward[{remote}]: messagesd did not answer in {TELL_WITHIN:?}"),
    }
    Err(Error::Stopped)
}

fn first_call(partner: &ForwardRemoteConfig) -> Result<station::Id, Error> {
    let remote = partner.id;
    // If the connect script starts by calling a station, call that
    // one instead of the remote.
    let script = Script::new(parse_script(&partner.connect_script));
    let Some(first_call) = script.first_connect_call() else { return Ok(remote) };
    let id = first_call
        .parse::<station::Id>()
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

#[cfg(test)]
mod tests;
