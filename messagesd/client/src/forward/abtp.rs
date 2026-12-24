// SPDX-License-Identifier: ISC

use bytes::{Bytes, BytesMut};
use tokio::time::Duration;
use tokio_util::codec::Decoder;

use crate::forward::Gone;
use crate::forward::session::Link;
use urf::circuit::Delimited;
use urf::types::circuit::Received;
use urf_forward::abtp::framing;

pub fn framed(frame: &[u8]) -> Bytes {
    Bytes::from(framing::encode(frame))
}

pub struct Frames {
    decoder: Delimited<cobs::DecodeError>,
    buf: BytesMut,
}

impl Default for Frames {
    fn default() -> Self {
        Self { decoder: framing::frames(), buf: BytesMut::new() }
    }
}

impl Frames {
    pub async fn next(&mut self, link: &mut impl Link, wait: Duration) -> Result<Vec<u8>, Gone> {
        loop {
            if let Some(frame) =
                self.decoder.decode(&mut self.buf).map_err(|e| Gone::Malformed(e.to_string()))?
            {
                return Ok(frame);
            }
            let received =
                tokio::time::timeout(wait, link.recv()).await.map_err(|_| Gone::Silent(wait))?;
            self.take(received)?;
        }
    }

    fn take(&mut self, received: Result<Received, urf::circuit::Error>) -> Result<(), Gone> {
        if let Some(data) = Gone::heard(received)? {
            self.buf.extend_from_slice(&data);
        }
        Ok(())
    }
}
