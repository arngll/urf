// SPDX-License-Identifier: ISC

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{Size, Terminal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Data(Bytes),
    Terminal(Terminal),
}

pub trait Source: Send {
    fn next(&mut self) -> impl Future<Output = Result<Option<Input>, String>> + Send;
}

pub trait Sink: Send {
    fn show(&mut self, data: Bytes) -> impl Future<Output = Result<(), String>> + Send;

    fn set_terminal(
        &mut self,
        terminal: Terminal,
    ) -> impl Future<Output = Result<(), String>> + Send;

    fn finish(&mut self) -> impl Future<Output = Result<(), String>> + Send;
}

const CHUNK: usize = 16 * 1024;

pub(super) struct Octets<R> {
    from: R,
    chunk: Vec<u8>,
}

impl<R> Octets<R> {
    pub(super) fn new(from: R) -> Self {
        Self { from, chunk: vec![0; CHUNK] }
    }
}

impl<R: AsyncRead + Unpin + Send> Source for Octets<R> {
    async fn next(&mut self) -> Result<Option<Input>, String> {
        let length = self.from.read(&mut self.chunk).await.map_err(|e| e.to_string())?;
        let read = Bytes::copy_from_slice(&self.chunk[..length]);
        Ok((length > 0).then_some(Input::Data(read)))
    }
}

pub(super) struct Stream<W, F> {
    pub(super) to: W,
    pub(super) resize: F,
}

impl<W, F> Sink for Stream<W, F>
where
    W: AsyncWrite + Unpin + Send,
    F: Fn(Size) + Send,
{
    async fn show(&mut self, data: Bytes) -> Result<(), String> {
        let written = async {
            self.to.write_all(&data).await?;
            self.to.flush().await
        };
        written.await.map_err(|e: std::io::Error| e.to_string())
    }

    async fn set_terminal(&mut self, terminal: Terminal) -> Result<(), String> {
        if let Terminal::Size(size) = terminal {
            (self.resize)(size);
        }
        Ok(())
    }

    async fn finish(&mut self) -> Result<(), String> {
        self.to.shutdown().await.map_err(|e| e.to_string())
    }
}
