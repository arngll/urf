// SPDX-License-Identifier: ISC

use std::net::SocketAddr;

use tokio_util::sync::CancellationToken;

use internet_utils::serve::Binding;
use internet_utils::tls::{self, NoStationCertificate, TlsState};
use urf_config::services::{TcpBinding, TlsConfig};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("TLS configuration error on {addr}: {why}")]
    Tls { addr: SocketAddr, why: String },
    #[error(transparent)]
    NoStationCertificate(#[from] NoStationCertificate),
    #[error(transparent)]
    HostKey(#[from] crate::host_key::Error),
}

pub(crate) fn load(addr: SocketAddr, files: &TlsConfig) -> Result<TlsState, Error> {
    tls::load_from_pem(&files.cert, &files.key).map_err(|e| Error::Tls { addr, why: e.to_string() })
}

pub struct Listening {
    pub certificate: Option<TlsConfig>,
    pub cancel: CancellationToken,
}

impl Listening {
    pub fn binding(&self, binding: &TcpBinding) -> Result<Binding, Error> {
        let files = tls::presented(binding, self.certificate.as_ref())?;
        let tls = files.map(|files| load(binding.addr, files)).transpose()?;
        Ok(Binding { addr: binding.addr, cancel: self.cancel.clone(), tls })
    }
}
