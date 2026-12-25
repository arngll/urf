// SPDX-License-Identifier: ISC

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use urf::circuit::{Outbound, Outgoing};
use urf_term::{Error, Tty};

const POLL: Duration = Duration::from_millis(500);
pub(super) const QUIET: Duration = Duration::from_millis(500);

enum Step {
    Moved,
    Taken,
    Unknown,
}

pub(crate) struct Output {
    flushing: Option<Pin<Box<dyn Future<Output = Result<(), Error>> + Send>>>,
    outbound: Option<Arc<dyn Outbound>>,
    last: Option<Outgoing>,
    settled: bool,
}

impl Output {
    pub(super) fn new(tty: &Tty, outbound: Option<Arc<dyn Outbound>>, flush_in: Duration) -> Self {
        let writer = tty.writer();
        let flushing = Box::pin(async move {
            if !flush_in.is_zero() {
                tokio::time::sleep(flush_in).await;
            }
            writer.flush().await
        });
        Self { flushing: Some(flushing), outbound, last: None, settled: false }
    }

    pub(crate) async fn moved(&mut self) {
        if self.settled {
            return std::future::pending().await;
        }
        match self.step().await {
            Step::Moved => {}
            Step::Taken => self.settled = true,
            Step::Unknown => {
                self.settled = true;
                std::future::pending().await
            }
        }
    }

    async fn step(&mut self) -> Step {
        loop {
            if let Some(flushing) = &mut self.flushing {
                let flushed = match self.outbound {
                    Some(_) => tokio::time::timeout(POLL, flushing).await.ok(),
                    None => Some(flushing.await),
                };
                match flushed {
                    Some(Ok(())) => self.flushing = None,
                    Some(Err(_)) => return Step::Unknown,
                    None => {}
                }
            } else {
                tokio::time::sleep(POLL).await;
            }
            let Some(outbound) = &self.outbound else { return Step::Taken };
            let Ok(now) = outbound.outgoing().await else { return Step::Unknown };
            if self.flushing.is_none() && now.is_acknowledged() {
                return Step::Taken;
            }
            if self.last.replace(now).is_some_and(|last| last != now) {
                return Step::Moved;
            }
        }
    }
}
