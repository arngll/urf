// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Result, anyhow};
use twaudio::backend::{AudioInput, AudioOutput};

use crate::clock::Clock;
use crate::stall::{Deliveries, Next};
use crate::sync::{Mutex, MutexGuard};

pub(crate) struct AudioStreams {
    pub(crate) output: Box<dyn AudioOutput>,
    pub(crate) input: Box<dyn AudioInput>,
}

#[derive(Clone)]
pub(crate) struct Output(Arc<Mutex<Option<Box<dyn AudioOutput>>>>);

impl Output {
    pub(crate) fn new(output: Box<dyn AudioOutput>) -> Self {
        Self(Arc::new(Mutex::new(Some(output))))
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Option<Box<dyn AudioOutput>>> {
        self.0.lock().unwrap()
    }

    pub(crate) fn is_open(&self) -> bool {
        self.lock().is_some()
    }

    pub(crate) fn close(&self) {
        *self.lock() = None;
    }

    fn open(&self, output: Box<dyn AudioOutput>) {
        *self.lock() = Some(output);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Read {
    Samples(usize),
    Nothing,
    Stalled,
}

type Open = Box<dyn FnMut() -> Result<AudioStreams> + Send>;

pub(crate) struct Card {
    channel_id: String,
    device: String,
    open: Open,
    input: Option<Box<dyn AudioInput>>,
    output: Output,
    deliveries: Deliveries,
    reopen_error: Option<anyhow::Error>,
}

impl Card {
    pub(crate) fn open(
        channel_id: &str,
        device: &str,
        now: Instant,
        mut open: impl FnMut() -> Result<AudioStreams> + Send + 'static,
    ) -> Result<Self> {
        let AudioStreams { output, input } = open()?;
        Ok(Self {
            channel_id: channel_id.to_owned(),
            device: device.to_owned(),
            open: Box::new(open),
            input: Some(input),
            output: Output::new(output),
            deliveries: Deliveries::starting(now),
            reopen_error: None,
        })
    }

    pub(crate) fn output(&self) -> Output {
        self.output.clone()
    }

    pub(crate) fn read(&mut self, buf: &mut [f32], clock: &dyn Clock) -> Result<Read> {
        let count = self.input.as_mut().map_or(0, |input| input.read(buf));
        let now = clock.now();
        if count > 0 {
            if let Some(silence) = self.deliveries.samples(now) {
                tracing::info!(
                    channel = %self.channel_id,
                    card = %self.device,
                    "the sound card delivers samples again after {} s",
                    silence.as_secs()
                );
            }
            return Ok(Read::Samples(count));
        }
        match self.deliveries.nothing(now) {
            Next::Wait => Ok(Read::Nothing),
            Next::ReportStall => {
                tracing::error!(
                    channel = %self.channel_id,
                    card = %self.device,
                    "the sound card has stopped delivering samples; the channel reads busy while timberwolf reopens the card"
                );
                Ok(Read::Stalled)
            }
            Next::Reopen => {
                self.reopen_error = self.reopen().err();
                self.deliveries.reopened(clock.now());
                Ok(Read::Nothing)
            }
            Next::GiveUp => Err(self.lost(now)),
        }
    }

    fn reopen(&mut self) -> Result<()> {
        self.input = None;
        self.output.close();
        let AudioStreams { output, input } = (self.open)()?;
        self.output.open(output);
        self.input = Some(input);
        Ok(())
    }

    fn lost(&mut self, now: Instant) -> anyhow::Error {
        let lost = format!(
            "channel '{}': sound card '{}' has delivered no samples for {} s",
            self.channel_id,
            self.device,
            self.deliveries.silence(now).as_secs()
        );
        match self.reopen_error.take() {
            Some(error) => error.context(lost),
            None => anyhow!(lost),
        }
    }
}

#[cfg(test)]
mod tests;
