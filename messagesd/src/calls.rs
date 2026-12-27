// SPDX-License-Identifier: ISC

pub mod program;

use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use tokio_util::task::{JoinMap, TaskTracker};

use messagesd_client::forward::Called;
use urf::station;

#[tonic::async_trait]
pub trait Program: Send + Sync {
    async fn start(
        &self,
        partner: &station::Id,
        stopping: CancellationToken,
    ) -> std::io::Result<BoxFuture<'static, ()>>;
}

pub(crate) struct Calls {
    program: Arc<dyn Program>,
    running: JoinMap<station::Id, ()>,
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
        while self.running.try_join_next().is_some() {}
        if self.running.contains_key(remote) {
            return Called::AlreadyForwarding;
        }
        match self.program.start(remote, self.stopping.clone()).await {
            Ok(running) => {
                self.running.spawn(*remote, self.unfinished.track_future(running));
                Called::Started
            }
            Err(e) => {
                log::error!("Forward[{remote}]: cannot start: {e}");
                Called::Failed(e.to_string())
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
