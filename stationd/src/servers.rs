// SPDX-License-Identifier: ISC

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use internet_utils::serve::Serving;
use internet_utils::tls::TlsState;
use urf::config::services::{Bindings, ServicesConfig, TcpBinding, Tls};
use urf::port_file::Listeners;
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
    pub packetd: Arc<urf::packetd::Protocol>,
    pub forward: Option<urf::mail::forward::Handle>,
    pub tls: Option<TlsState>,
    pub gateway: bool,
    pub cancel: CancellationToken,
}

impl Servers {
    pub fn presented(&self, binding: &TcpBinding) -> Result<Option<TlsState>, Error> {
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

    pub fn binding(&self, binding: &TcpBinding) -> Result<internet_utils::serve::Binding, Error> {
        let tls = self.presented(binding)?;
        Ok(internet_utils::serve::Binding { addr: binding.addr, cancel: self.cancel.clone(), tls })
    }

    pub async fn serve<F, Fut>(
        &self,
        name: &str,
        bindings: &Bindings,
        listeners: &mut Listeners,
        start: F,
    ) -> Result<(), Error>
    where
        F: Fn(internet_utils::serve::Binding) -> Fut,
        Fut: Future<Output = Result<Serving, std::io::Error>>,
    {
        for binding in bindings.iter() {
            match start(self.binding(binding)?).await {
                Ok(serving) => listeners.add(name, serving.local),
                Err(e) => log::error!("{name} server on {} failed to start: {e}", binding.addr),
            }
        }
        Ok(())
    }

    pub async fn start(
        &self,
        services: &ServicesConfig,
        listeners: &mut Listeners,
    ) -> Result<(), Error> {
        let mail = services.bbs.as_ref();
        if let Some(cfg) = mail.and_then(|m| m.listeners.smtp.as_ref()) {
            self.serve("smtp", &cfg.tcp, listeners, |binding| {
                crate::smtp::start_smtp_server(
                    binding,
                    self.auth.clone(),
                    self.my_id,
                    self.forward.clone(),
                    self.gateway,
                )
            })
            .await?;
        }
        if let Some(cfg) = mail.and_then(|m| m.listeners.pop3.as_ref()) {
            self.serve("pop3", &cfg.tcp, listeners, |binding| {
                crate::pop3::start_pop3_server(
                    binding,
                    self.auth.clone(),
                    self.my_id,
                    self.stores.messages.clone(),
                )
            })
            .await?;
        }
        if let Some(cfg) = mail.and_then(|m| m.listeners.nntp.as_ref()) {
            self.serve("nntp", &cfg.tcp, listeners, |binding| {
                crate::nntp::server::start_nntp_server(
                    binding,
                    self.auth.clone(),
                    self.my_id,
                    self.stores.messages.clone(),
                    self.forward.clone(),
                )
            })
            .await?;
        }
        if let Some(cfg) = mail.and_then(|m| m.listeners.imap.as_ref()) {
            self.serve("imap", &cfg.tcp, listeners, |binding| {
                crate::imap::server::start_imap_server(
                    binding,
                    self.auth.clone(),
                    self.my_id,
                    self.stores.messages.clone(),
                )
            })
            .await?;
        }
        if let Some(cfg) = mail.and_then(|m| m.listeners.ftp.as_ref()) {
            self.serve("ftp", &cfg.tcp, listeners, |binding| {
                crate::ftp::start_ftp_server(
                    binding,
                    cfg.passive_ports,
                    self.auth.clone(),
                    self.my_id,
                    self.stores.messages.clone(),
                )
            })
            .await?;
        }
        if let Some(cfg) = &services.finger {
            self.serve("finger", &cfg.tcp, listeners, |binding| {
                crate::finger::start_finger_server(
                    binding,
                    crate::finger::FingerState {
                        node_id: self.my_id,
                        table: self.table.clone(),
                        profiles: self.stores.profiles.clone(),
                    },
                )
            })
            .await?;
        }
        if let Some(cfg) = &services.relay {
            self.serve("relay", &cfg.tcp, listeners, |binding| {
                crate::relay::start_relay_server(
                    binding,
                    cfg.fallback_to_relay,
                    if cfg.authenticate {
                        crate::relay::Login::Checked(self.auth.clone())
                    } else {
                        crate::relay::Login::Open
                    },
                    self.packetd.clone(),
                    self.forward.clone(),
                )
            })
            .await?;
        }
        Ok(())
    }
}
