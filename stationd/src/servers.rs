// SPDX-License-Identifier: ISC

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use urf::config::services::{Bindings, ServicesConfig, TcpBinding, Tls};
use urf::tls::TlsState;
use urf::types::station;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("TLS configuration error on {addr}: {why}")]
    Tls { addr: SocketAddr, why: String },
    #[error("{0}: tls asks for the station's certificate, and the station has none")]
    NoStationCertificate(SocketAddr),
}

pub struct Servers {
    pub my_id: station::Id,
    pub auth: urf::auth::AuthService,
    pub stores: urf::store::Stores,
    pub table: crate::table::Table,
    pub packetd: Arc<urf::packet::Protocol>,
    pub forward: Option<urf::mail::forward::Handle>,
    pub tls: Option<TlsState>,
    pub gateway: bool,
    pub cancel: CancellationToken,
}

impl Servers {
    pub fn presented(&self, binding: &TcpBinding) -> Result<Option<TlsState>, Error> {
        match &binding.tls {
            None => Ok(None),
            Some(Tls::Own(own)) => urf::tls::load_from_pem(&own.cert, &own.key)
                .map(Some)
                .map_err(|e| Error::Tls { addr: binding.addr, why: e.to_string() }),
            Some(Tls::Station) => {
                self.tls.clone().map(Some).ok_or(Error::NoStationCertificate(binding.addr))
            }
        }
    }

    fn binding(&self, addr: SocketAddr, tls: Option<TlsState>) -> urf::serve::Binding {
        urf::serve::Binding { addr, cancel: self.cancel.clone(), tls }
    }

    async fn serve<F, Fut>(
        &self,
        name: &str,
        bindings: &Bindings,
        handles: &mut Vec<JoinHandle<()>>,
        start: F,
    ) -> Result<(), Error>
    where
        F: Fn(SocketAddr, Option<TlsState>) -> Fut,
        Fut: Future<Output = Result<JoinHandle<()>, std::io::Error>>,
    {
        for binding in bindings.iter() {
            let addr = binding.addr;
            match start(addr, self.presented(binding)?).await {
                Ok(handle) => {
                    log::info!("{name} server on {addr} started");
                    handles.push(handle);
                }
                Err(e) => log::error!("{name} server on {addr} failed to start: {e}"),
            }
        }
        Ok(())
    }

    pub async fn start(&self, services: &ServicesConfig) -> Result<Vec<JoinHandle<()>>, Error> {
        let mut handles = Vec::new();
        let mail = services.bbs.as_ref();
        if let Some(cfg) = mail.and_then(|m| m.listeners.smtp.as_ref()) {
            self.serve("SMTP", &cfg.tcp, &mut handles, |addr, tls| {
                crate::smtp::start_smtp_server(
                    self.binding(addr, tls),
                    self.auth.clone(),
                    self.my_id,
                    self.forward.clone(),
                    self.gateway,
                )
            })
            .await?;
        }
        if let Some(cfg) = mail.and_then(|m| m.listeners.pop3.as_ref()) {
            self.serve("POP3", &cfg.tcp, &mut handles, |addr, tls| {
                crate::pop3::start_pop3_server(
                    self.binding(addr, tls),
                    self.auth.clone(),
                    self.my_id,
                    self.stores.messages.clone(),
                )
            })
            .await?;
        }
        if let Some(cfg) = mail.and_then(|m| m.listeners.nntp.as_ref()) {
            self.serve("NNTP", &cfg.tcp, &mut handles, |addr, tls| {
                crate::nntp::server::start_nntp_server(
                    self.binding(addr, tls),
                    self.auth.clone(),
                    self.my_id,
                    self.stores.messages.clone(),
                    self.forward.clone(),
                )
            })
            .await?;
        }
        if let Some(cfg) = mail.and_then(|m| m.listeners.imap.as_ref()) {
            self.serve("IMAP", &cfg.tcp, &mut handles, |addr, tls| {
                crate::imap::server::start_imap_server(
                    self.binding(addr, tls),
                    self.auth.clone(),
                    self.my_id,
                    self.stores.messages.clone(),
                )
            })
            .await?;
        }
        if let Some(cfg) = mail.and_then(|m| m.listeners.ftp.as_ref()) {
            self.serve("FTP", &cfg.tcp, &mut handles, |addr, _tls| {
                crate::ftp::start_ftp_server(
                    addr,
                    cfg.passive_ports,
                    self.auth.clone(),
                    self.my_id,
                    self.stores.messages.clone(),
                    self.cancel.clone(),
                )
            })
            .await?;
        }
        if let Some(cfg) = &services.finger {
            self.serve("Finger", &cfg.tcp, &mut handles, |addr, _tls| {
                crate::finger::start_finger_server(
                    addr,
                    crate::finger::FingerState {
                        node_id: self.my_id,
                        table: self.table.clone(),
                        profiles: self.stores.profiles.clone(),
                    },
                    self.cancel.clone(),
                )
            })
            .await?;
        }
        if let Some(cfg) = &services.relay {
            self.serve("Relay", &cfg.tcp, &mut handles, |addr, _tls| {
                crate::relay::start_relay_server(
                    addr,
                    cfg.fallback_to_relay,
                    if cfg.authenticate {
                        crate::relay::Login::Checked(self.auth.clone())
                    } else {
                        crate::relay::Login::Open
                    },
                    self.packetd.clone(),
                    self.forward.clone(),
                    self.cancel.clone(),
                )
            })
            .await?;
        }
        Ok(handles)
    }
}
