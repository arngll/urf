// SPDX-License-Identifier: ISC

use std::future::poll_fn;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use urf::circuit::{Outbound, Outgoing};
use urf_term::{Error, Tty};

use super::State;
use crate::command::eval::BoxFuture;

const POLL: Duration = Duration::from_millis(500);
pub(super) const QUIET: Duration = Duration::from_millis(500);

enum Step {
    Moved,
    Taken,
    Unknown,
}

impl State {
    pub(crate) async fn deliver(
        &mut self,
        tty: &mut Tty,
        text: &str,
    ) -> Result<Delivered, Stopped> {
        let resets = match &self.outbound {
            Some(outbound) => outbound.outgoing().await.ok().map(|before| before.resets),
            None => None,
        };
        self.say(tty, text).await?;
        self.output(tty).unless_reset_since(resets).delivered(self).await
    }

    pub(crate) async fn say(
        &mut self,
        tty: &mut Tty,
        text: impl AsRef<[u8]>,
    ) -> Result<(), Stopped> {
        let output = self.output_once_quiet(tty);
        self.unless_idle(output, tty.send_bytes(text.as_ref())).await
    }

    pub(crate) async fn timed_out(&mut self, tty: &mut Tty) -> Result<(), Stopped> {
        self.say(tty, "Timeout\n").await
    }

    pub(crate) async fn drain(&mut self, tty: &Tty) -> Result<Delivered, Stopped> {
        self.touch();
        self.output(tty).delivered(self).await
    }

    pub(crate) async fn unless_idle<T>(
        &mut self,
        mut output: Output,
        io: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Stopped> {
        let mut io = pin!(io);
        let at_once = poll_fn(|cx| Poll::Ready(io.as_mut().poll(cx))).await;
        if let Poll::Ready(done) = at_once {
            return Ok(done?);
        }
        loop {
            let idle_deadline = self.idle_deadline();
            tokio::select! {
                biased;
                done = &mut io => {
                    self.touch();
                    return Ok(done?);
                }
                () = output.moved() => self.touch(),
                () = tokio::time::sleep_until(idle_deadline) => {
                    return Err(Stopped::Idle(self.idle_timeout));
                }
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Stopped {
    #[error("nothing has passed for {0:?}")]
    Idle(Duration),
    #[error(transparent)]
    Tty(#[from] Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivered {
    Yes,
    Unknown,
}

pub(crate) struct Output {
    flushing: Option<BoxFuture<'static, Result<(), Error>>>,
    outbound: Option<Arc<dyn Outbound>>,
    last: Option<Outgoing>,
    resets: Option<u64>,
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
        Self { flushing: Some(flushing), outbound, last: None, resets: None, settled: false }
    }

    fn unless_reset_since(self, resets: Option<u64>) -> Self {
        Self { resets, ..self }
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

    async fn delivered(mut self, state: &mut State) -> Result<Delivered, Stopped> {
        loop {
            let idle_deadline = state.idle_deadline();
            tokio::select! {
                step = self.step() => match step {
                    Step::Moved => state.touch(),
                    Step::Taken => {
                        state.touch();
                        return Ok(Delivered::Yes);
                    }
                    Step::Unknown => return Ok(Delivered::Unknown),
                },
                () = tokio::time::sleep_until(idle_deadline) => {
                    return Err(Stopped::Idle(state.idle_timeout));
                }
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
