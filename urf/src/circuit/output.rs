// SPDX-License-Identifier: ISC

use std::future::poll_fn;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio::time::Instant;

use super::{Error, Outbound, Outgoing};

const POLL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("nothing has passed for {0:?}")]
pub struct Idle(pub Duration);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivered {
    Yes,
    Unknown,
}

enum Step {
    Moved,
    Taken,
    Unknown,
}

pub struct Output {
    flushing: Option<BoxFuture<'static, Result<(), Error>>>,
    outbound: Option<Arc<dyn Outbound>>,
    last: Option<Outgoing>,
    resets: Option<u64>,
    settled: bool,
}

impl Output {
    pub fn new<E>(
        flush: impl Future<Output = Result<(), E>> + Send + 'static,
        outbound: Option<Arc<dyn Outbound>>,
    ) -> Self {
        let flushing = Box::pin(async move { flush.await.map_err(|_| Error::Disconnected) });
        Self { flushing: Some(flushing), outbound, last: None, resets: None, settled: false }
    }

    pub fn of(outbound: Option<Arc<dyn Outbound>>) -> Self {
        Self::new(std::future::ready(Ok::<(), Error>(())), outbound)
    }

    #[must_use]
    pub fn unless_reset_since(self, resets: Option<u64>) -> Self {
        Self { resets, ..self }
    }

    pub async fn unless_idle<T>(
        mut self,
        last_activity: &mut Instant,
        limit: Duration,
        io: impl Future<Output = T>,
    ) -> Result<T, Idle> {
        let mut io = pin!(io);
        let at_once = poll_fn(|cx| Poll::Ready(io.as_mut().poll(cx))).await;
        if let Poll::Ready(done) = at_once {
            return Ok(done);
        }
        loop {
            let idle_deadline = *last_activity + limit;
            tokio::select! {
                biased;
                done = &mut io => {
                    *last_activity = Instant::now();
                    return Ok(done);
                }
                () = self.moved() => *last_activity = Instant::now(),
                () = tokio::time::sleep_until(idle_deadline) => return Err(Idle(limit)),
            }
        }
    }

    pub async fn moved(&mut self) {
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

    pub async fn delivered(
        mut self,
        last_activity: &mut Instant,
        limit: Duration,
    ) -> Result<Delivered, Idle> {
        loop {
            let idle_deadline = *last_activity + limit;
            tokio::select! {
                step = self.step() => match step {
                    Step::Moved => *last_activity = Instant::now(),
                    Step::Taken => {
                        *last_activity = Instant::now();
                        return Ok(Delivered::Yes);
                    }
                    Step::Unknown => return Ok(Delivered::Unknown),
                },
                () = tokio::time::sleep_until(idle_deadline) => return Err(Idle(limit)),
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
            if self.resets.is_some_and(|resets| resets != now.resets) {
                return Step::Unknown;
            }
            if self.flushing.is_none() && now.is_acknowledged() {
                return Step::Taken;
            }
            if self.last.replace(now).is_some_and(|last| last != now) {
                return Step::Moved;
            }
        }
    }
}

#[cfg(test)]
mod tests;
