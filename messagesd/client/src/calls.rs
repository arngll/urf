// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use tokio::sync::oneshot;
use tonic::Status;
use tonic::transport::Channel;
use urf::store::{StoreError, actor};

#[derive(Clone)]
pub(crate) struct Calls {
    running: Arc<Running>,
    channel: Channel,
    within: Duration,
}

struct Running {
    runtime: tokio::runtime::Handle,
    _until: oneshot::Sender<()>,
}

impl Calls {
    pub(crate) fn start(
        within: Duration,
        connect: impl FnOnce() -> std::io::Result<Channel>,
    ) -> Result<Self, StoreError> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let channel = {
            let _entered = runtime.enter();
            connect()?
        };
        let (until, dropped) = oneshot::channel();
        let running = Arc::new(Running { runtime: runtime.handle().clone(), _until: until });
        std::thread::Builder::new().name("messagesd-calls".to_owned()).spawn(move || {
            let _ = runtime.block_on(dropped);
        })?;
        Ok(Self { running, channel, within })
    }

    pub(crate) fn channel(&self) -> Channel {
        self.channel.clone()
    }

    pub(crate) fn run<T: Send + 'static>(
        &self,
        call: impl Future<Output = Result<T, Status>> + Send + 'static,
    ) -> Result<T, StoreError> {
        let within = self.within;
        let (answer, answers) = sync_channel(1);
        self.running.runtime.spawn(async move {
            let _ = answer.send(tokio::time::timeout(within, call).await);
        });
        match actor::reply(&answers)? {
            Ok(Ok(answered)) => Ok(answered),
            Ok(Err(status)) => Err(crate::wire::error(&status)),
            Err(_) => Err(StoreError::Messagesd(format!("no reply within {within:?}"))),
        }
    }
}
