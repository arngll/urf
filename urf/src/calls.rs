// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use tokio::sync::oneshot;
use tonic::Status;
use tonic::transport::Channel;

use crate::store::actor;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", said(.0))]
    Refused(Box<Status>),
    #[error("no reply within {0:?}")]
    NoReply(Duration),
    #[error("the thread that makes the calls is gone")]
    Gone,
}

pub fn said(status: &Status) -> String {
    let causes = std::iter::successors(std::error::Error::source(status), |cause| cause.source());
    match causes.last() {
        Some(cause) => format!("{}: {cause}", status.message()),
        None => status.message().to_owned(),
    }
}

#[derive(Clone)]
pub struct Calls {
    running: Arc<Running>,
    channel: Channel,
    within: Duration,
}

struct Running {
    runtime: tokio::runtime::Handle,
    _until: Option<oneshot::Sender<()>>,
}

impl Calls {
    pub fn start(
        name: &str,
        within: Duration,
        connect: impl FnOnce() -> std::io::Result<Channel>,
    ) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let channel = {
            let _entered = runtime.enter();
            connect()?
        };
        let (until, dropped) = oneshot::channel();
        let running = Arc::new(Running { runtime: runtime.handle().clone(), _until: Some(until) });
        std::thread::Builder::new().name(name.to_owned()).spawn(move || {
            let _ = runtime.block_on(dropped);
        })?;
        Ok(Self { running, channel, within })
    }

    pub fn on_this_runtime(channel: Channel, within: Duration) -> Self {
        let running = Running { runtime: tokio::runtime::Handle::current(), _until: None };
        Self { running: Arc::new(running), channel, within }
    }

    pub fn channel(&self) -> Channel {
        self.channel.clone()
    }

    pub fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        self.running.runtime.spawn(task);
    }

    pub async fn ask<T: Send + 'static>(
        &self,
        call: impl Future<Output = Result<T, Status>> + Send + 'static,
    ) -> Result<T, Error> {
        let within = self.within;
        let asked =
            self.running.runtime.spawn(async move { tokio::time::timeout(within, call).await });
        answered(asked.await.map_err(|_| Error::Gone)?, within)
    }

    pub async fn ask_without_limit<T: Send + 'static>(
        &self,
        call: impl Future<Output = Result<T, Status>> + Send + 'static,
    ) -> Result<T, Error> {
        let answer = self.running.runtime.spawn(call).await.map_err(|_| Error::Gone)?;
        answer.map_err(|status| Error::Refused(Box::new(status)))
    }

    pub fn run<T: Send + 'static>(
        &self,
        call: impl Future<Output = Result<T, Status>> + Send + 'static,
    ) -> Result<T, Error> {
        let within = self.within;
        let (answer, answers) = sync_channel(1);
        self.running.runtime.spawn(async move {
            let _ = answer.send(tokio::time::timeout(within, call).await);
        });
        answered(actor::reply(&answers).map_err(|_| Error::Gone)?, within)
    }
}

fn answered<T>(
    answer: Result<Result<T, Status>, tokio::time::error::Elapsed>,
    within: Duration,
) -> Result<T, Error> {
    match answer {
        Ok(Ok(answered)) => Ok(answered),
        Ok(Err(status)) => Err(Error::Refused(Box::new(status))),
        Err(_) => Err(Error::NoReply(within)),
    }
}
