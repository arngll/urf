// SPDX-License-Identifier: ISC

use std::net::SocketAddr;

use tokio_util::sync::CancellationToken;

use internet_utils::serve::Binding;
use internet_utils::tls::TlsState;
use urf::config::services::{TcpBinding, Tls};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("TLS configuration error on {addr}: {why}")]
    Tls { addr: SocketAddr, why: String },
    #[error("{0}: tls asks for the station's certificate, and the station has none")]
    NoStationCertificate(SocketAddr),
}

pub struct Listening {
    pub users: userd_client::Client,
    pub tls: Option<TlsState>,
    pub cancel: CancellationToken,
    pub closing: CancellationToken,
}

impl Listening {
    fn presented(&self, binding: &TcpBinding) -> Result<Option<TlsState>, Error> {
        match &binding.tls {
            None => Ok(None),
            Some(Tls::Own(own)) => internet_utils::tls::load_from_pem(&own.cert, &own.key)
                .map(Some)
                .map_err(|e| Error::Tls { addr: binding.addr, why: e.to_string() }),
            Some(Tls::Station) => {
                self.tls.clone().map(Some).ok_or(Error::NoStationCertificate(binding.addr))
            }
        }
    }

    pub fn binding(&self, binding: &TcpBinding) -> Result<Binding, Error> {
        let tls = self.presented(binding)?;
        Ok(Binding {
            addr: binding.addr,
            cancel: self.cancel.clone(),
            closing: self.closing.clone(),
            tls,
        })
    }
}
