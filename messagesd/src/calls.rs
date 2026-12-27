// SPDX-License-Identifier: ISC

pub mod program;

use std::sync::Arc;

use futures_util::future::{BoxFuture, FutureExt};
use tokio::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use tokio_util::task::{JoinMap, TaskTracker};

use messagesd_client::forward::Called;
use urf::station;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    OutcomeTold,
    OutcomeUntold,
}

#[tonic::async_trait]
pub trait Program: Send + Sync {
    async fn start(
        &self,
        partner: &station::Id,
        stopping: CancellationToken,
    ) -> std::io::Result<BoxFuture<'static, Ended>>;
}

pub(crate) struct Untold {
    pub(crate) remote: station::Id,
    pub(crate) after: Duration,
}

pub(crate) struct Calls {
    program: Arc<dyn Program>,
    running: JoinMap<station::Id, (Ended, Duration)>,
    unfinished: TaskTracker,
    starting: bool,
    stopping: CancellationToken,
}

impl Calls {
    pub(crate) fn new(program: Arc<dyn Program>) -> Self {
        Self {
            program,
            running: JoinMap::new(),
            unfinished: TaskTracker::new(),
            starting: true,
            stopping: CancellationToken::new(),
        }
    }

    pub(crate) async fn call(&mut self, remote: &station::Id) -> Called {
        if !self.starting {
            log::debug!("Forward[{remote}]: not called, the station is shutting down");
            return Called::Failed("the station is shutting down".to_owned());
        }
        if self.running.contains_key(remote) {
            return Called::AlreadyForwarding;
        }
        let started = Instant::now();
        let (called, ending) = match self.program.start(remote, self.stopping.clone()).await {
            Ok(ending) => (Called::Started, ending),
            Err(e) => {
                log::error!("Forward[{remote}]: cannot start: {e}");
                (Called::Failed(e.to_string()), std::future::ready(Ended::OutcomeUntold).boxed())
            }
        };
        let ending = async move { (ending.await, started.elapsed()) };
        self.running.spawn(*remote, self.unfinished.track_future(ending));
        called
    }

    pub(crate) async fn untold(&mut self) -> Untold {
        loop {
            let Some((remote, ended)) = self.running.join_next().await else {
                return std::future::pending().await;
            };
            let (ended, after) = ended.unwrap_or_else(|e| {
                log::error!("Forward[{remote}]: cannot learn how its program ended: {e}");
                (Ended::OutcomeUntold, Duration::ZERO)
            });
            if ended == Ended::OutcomeUntold && !self.stopping.is_cancelled() {
                return Untold { remote, after };
            }
        }
    }

    pub(crate) fn start_no_more(&mut self) {
        self.starting = false;
    }

    pub(crate) fn end(&mut self) -> TaskTracker {
        self.start_no_more();
        self.stopping.cancel();
        self.unfinished.close();
        self.unfinished.clone()
    }
}

#[cfg(test)]
mod tests;
