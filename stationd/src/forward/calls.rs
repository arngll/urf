// SPDX-License-Identifier: ISC

pub(crate) mod program;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use futures_util::future::{BoxFuture, FutureExt};
use tokio::task::JoinHandle;
use tokio::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

use messagesd_client::forward::session::{Completion, Ledger};
use messagesd_client::forward::{Call, Called, Handle};
use urf::station;

const ASK_AGAIN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ended {
    OutcomeTold,
    OutcomeUntold,
}

pub(crate) trait Program: Send + Sync {
    fn start(
        &self,
        partner: &station::Id,
        stopping: CancellationToken,
    ) -> std::io::Result<BoxFuture<'static, Ended>>;
}

pub(crate) struct Setup {
    pub(crate) forward: Handle,
    pub(crate) partners: HashSet<station::Id>,
    pub(crate) program: Arc<dyn Program>,
}

pub(crate) fn spawn(
    setup: Setup,
    arriving: CancellationToken,
    stopping: CancellationToken,
) -> JoinHandle<()> {
    let Setup { forward, partners, program } = setup;
    let mut forwards = Forwards { forward, partners, program, stopping, running: HashMap::new() };
    tokio::spawn(async move {
        arriving.run_until_cancelled(forwards.run()).await;
        for running in forwards.running.into_values() {
            let _ = running.await;
        }
    })
}

struct Forwards {
    forward: Handle,
    partners: HashSet<station::Id>,
    program: Arc<dyn Program>,
    stopping: CancellationToken,
    running: HashMap<station::Id, JoinHandle<()>>,
}

impl Forwards {
    async fn run(&mut self) {
        loop {
            match self.forward.place_calls().await {
                Ok(mut calls) => {
                    while let Some(Call { remote, reply }) = calls.recv().await {
                        let _ = reply.send(Ok(self.call(&remote)));
                    }
                }
                Err(e) => log::warn!("asking which partners to call: {e}"),
            }
            tokio::time::sleep(ASK_AGAIN).await;
        }
    }

    fn forwarding_to(&self, remote: &station::Id) -> bool {
        self.running.get(remote).is_some_and(|running| !running.is_finished())
    }

    fn call(&mut self, remote: &station::Id) -> Called {
        if !self.partners.contains(remote) {
            log::warn!("Forward: unknown remote {remote}");
            return Called::NotAPartner;
        }
        if self.forwarding_to(remote) {
            return Called::AlreadyForwarding;
        }
        let (called, ending) = match self.program.start(remote, self.stopping.clone()) {
            Ok(ending) => (Called::Started, ending),
            Err(e) => {
                log::error!("Forward[{remote}]: cannot start: {e}");
                (Called::Failed, std::future::ready(Ended::OutcomeUntold).boxed())
            }
        };
        let following = follow(self.forward.clone(), *remote, ending, self.stopping.clone());
        self.running.insert(*remote, tokio::spawn(following));
        called
    }
}

async fn follow(
    forward: Handle,
    remote: station::Id,
    ending: BoxFuture<'static, Ended>,
    stopping: CancellationToken,
) {
    let started = Instant::now();
    if ending.await == Ended::OutcomeUntold {
        stopping.run_until_cancelled(tell_failed(&forward, &remote, started)).await;
    }
}

async fn tell_failed(forward: &Handle, remote: &station::Id, started: Instant) {
    match forward.tx_queue(remote).await {
        Ok(queued) => {
            Ledger::since(started, &queued).close(forward, remote, Completion::Incomplete).await;
        }
        Err(e) => log::warn!("Forward[{remote}]: what is still queued: {e}"),
    }
}

#[cfg(test)]
mod tests;
