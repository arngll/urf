// SPDX-License-Identifier: ISC

use std::time::Duration;

use urf::circuit::{Delivered, Idle, Output, Sender};
use urf_term::{Error, Tty};

use super::State;

const QUIET: Duration = Duration::from_millis(500);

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
        let output = self.output(tty).unless_reset_since(resets);
        self.delivered(output).await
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
        self.delivered(self.output(tty)).await
    }

    pub(crate) async fn hang_up(
        &self,
        circuit: &Sender,
        closed: impl Future<Output = ()>,
    ) -> Result<(), Stopped> {
        let output = Output::of(self.outbound.clone());
        Ok(circuit.hang_up(output, closed, self.last_activity, self.idle_timeout).await?)
    }

    pub(crate) async fn unless_idle<T>(
        &mut self,
        output: Output,
        io: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Stopped> {
        Ok(output.unless_idle(&mut self.last_activity, self.idle_timeout, io).await??)
    }

    async fn delivered(&mut self, output: Output) -> Result<Delivered, Stopped> {
        Ok(output.delivered(&mut self.last_activity, self.idle_timeout).await?)
    }

    pub(crate) fn output(&self, tty: &Tty) -> Output {
        let writer = tty.writer();
        Output::new(async move { writer.flush().await }, self.outbound.clone())
    }

    pub(crate) fn output_once_quiet(&self, tty: &Tty) -> Output {
        let writer = tty.writer();
        let flush = async move {
            tokio::time::sleep(QUIET).await;
            writer.flush().await
        };
        Output::new(flush, self.outbound.clone())
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Stopped {
    #[error(transparent)]
    Idle(#[from] Idle),
    #[error(transparent)]
    Tty(#[from] Error),
}
