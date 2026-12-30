// SPDX-License-Identifier: ISC

use bytes::Bytes;
use tokio::sync::oneshot;

use urf::circuit::{Sender, Terminal};
use urf_term::{Mode, NetworkHandle};

pub(super) struct Network(pub(super) Sender);

impl NetworkHandle for Network {
    async fn write(&mut self, data: &[u8]) {
        let _ = self.0.send(Bytes::copy_from_slice(data)).await;
    }

    async fn flush(&mut self, done: oneshot::Sender<()>) {
        let _ = self.0.flush(done).await;
    }

    async fn set_mode(&mut self, mode: Mode) {
        let _ = self.0.set_terminal(Terminal::Binary(mode == Mode::Raw)).await;
    }
}
