// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Result, anyhow};
use twaudio::backend::{AudioInput, AudioOutput};

use crate::clock::Clock;
use crate::stall::{Deliveries, Direction, Next, Outage, OutputState};
use crate::sync::{Mutex, MutexGuard};

pub(crate) struct AudioStreams {
    pub(crate) output: Box<dyn AudioOutput>,
    pub(crate) input: Box<dyn AudioInput>,
}

pub(crate) struct OpenOutput {
    pub(crate) stream: Box<dyn AudioOutput>,
    pub(crate) has_played: bool,
}

impl OpenOutput {
    fn new(stream: Box<dyn AudioOutput>) -> Self {
        Self { stream, has_played: false }
    }
}

#[derive(Clone)]
pub(crate) struct Output(Arc<Mutex<Option<OpenOutput>>>);

impl Output {
    pub(crate) fn new(output: Box<dyn AudioOutput>) -> Self {
        Self(Arc::new(Mutex::new(Some(OpenOutput::new(output)))))
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Option<OpenOutput>> {
        self.0.lock().unwrap()
    }

    pub(crate) fn is_open(&self) -> bool {
        self.lock().is_some()
    }

    pub(crate) fn close(&self) {
        *self.lock() = None;
    }

    fn open(&self, output: Box<dyn AudioOutput>) {
        *self.lock() = Some(OpenOutput::new(output));
    }

    fn state(&self) -> OutputState {
        let Ok(output) = self.0.try_lock() else {
            return OutputState::Open;
        };
        match &*output {
            None => OutputState::Closed,
            Some(output) if output.has_played => OutputState::Played,
            Some(_) => OutputState::Open,
        }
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
        let read = if count > 0 {
            self.deliveries.samples(now);
            Read::Samples(count)
        } else {
            Read::Nothing
        };
        match self.deliveries.next(now, self.output.state()) {
            Next::Wait => Ok(read),
            Next::Recovered(outage) => {
                self.log_recovery(outage, now);
                Ok(read)
            }
            Next::Report(direction) => {
                self.log_stop(direction);
                Ok(Read::Stalled)
            }
            Next::Reopen => {
                self.reopen_error = self.reopen().err();
                self.deliveries.reopened(clock.now());
                Ok(Read::Nothing)
            }
            Next::GiveUp(outage) => Err(self.lost(outage, now)),
        }
    }

    fn log_stop(&self, direction: Direction) {
        let stopped = match direction {
            Direction::Input => "delivering samples",
            Direction::Output => "playing",
        };
        tracing::error!(
            channel = %self.channel_id,
            card = %self.device,
            "the sound card has stopped {stopped}; the channel reads busy while timberwolf reopens the card"
        );
    }

    fn log_recovery(&self, outage: Outage, now: Instant) {
        let recovered = match outage.direction {
            Direction::Input => "delivers samples",
            Direction::Output => "plays",
        };
        tracing::info!(
            channel = %self.channel_id,
            card = %self.device,
            "the sound card {recovered} again after {} s",
            now.saturating_duration_since(outage.since).as_secs()
        );
    }

    fn reopen(&mut self) -> Result<()> {
        self.input = None;
        self.output.close();
        let AudioStreams { output, input } = (self.open)()?;
        self.output.open(output);
        self.input = Some(input);
        Ok(())
    }

    fn lost(&mut self, outage: Outage, now: Instant) -> anyhow::Error {
        let silence = match outage.direction {
            Direction::Input => "delivered no samples",
            Direction::Output => "played nothing",
        };
        let lost = format!(
            "channel '{}': sound card '{}' has {silence} for {} s",
            self.channel_id,
            self.device,
            now.saturating_duration_since(outage.since).as_secs()
        );
        match self.reopen_error.take() {
            Some(error) => error.context(lost),
            None => anyhow!(lost),
        }
    }
}

#[cfg(test)]
mod tests;
