// SPDX-License-Identifier: ISC

use std::io;

use camino::Utf8PathBuf;
use tokio::sync::OnceCell;
use tonic_health::server::HealthReporter;
use tracing::{info, warn};
use urf::handover::Tied;
use urf::listen::Listen;
use urf::port_file::Listeners;
use urf::wire::station::Step;

use super::handed::Passed;
use super::service::Service;
use super::{descriptor_socket, serving};
use crate::config::Sessions;

pub(crate) struct ClientSocket {
    sessions: Option<Sessions>,
    health: HealthReporter,
    port_file: Option<Utf8PathBuf>,
    served: OnceCell<()>,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum NotServed {
    #[error("the configuration names no socket for clients")]
    NotConfigured,
    #[error("clients cannot be served at {at}: {why}")]
    NotBound { at: Listen, why: io::Error },
}

impl ClientSocket {
    pub(crate) fn at(sessions: Option<Sessions>, health: HealthReporter) -> Self {
        Self { sessions, health, port_file: None, served: OnceCell::new() }
    }

    pub(crate) fn with_port_file(self, port_file: Option<Utf8PathBuf>) -> Self {
        Self { port_file, ..self }
    }

    pub(super) fn is_served(&self) -> bool {
        self.served.initialized()
    }

    pub(super) async fn serve(&self, service: &Service) -> Result<Step, NotServed> {
        let sessions = self.sessions.as_ref().ok_or(NotServed::NotConfigured)?;
        let mut step = Step::TakenBefore;
        let bound = self.served.get_or_try_init(async || {
            step = Step::Taken;
            self.bind(sessions, service).await
        });
        bound.await?;
        Ok(step)
    }

    async fn bind(&self, sessions: &Sessions, service: &Service) -> Result<(), NotServed> {
        let Sessions { address, descriptors } = sessions;
        if let Some(at) = descriptors {
            let listener = urf::listen::bind_unix(at.path()).map_err(|why| {
                NotServed::NotBound { at: Listen::Unix(at.path().to_owned()), why }
            })?;
            info!(%at, "passing descriptors");
            descriptor_socket::serve(listener, service.clients().clone());
        }
        self.bind_clients(address, service)
            .await
            .map_err(|why| NotServed::NotBound { at: address.clone(), why })
    }

    pub(super) fn serve_handed(&self, service: &Service, connection: Tied<Passed>) {
        let server = serving::clients(service, self.health.clone());
        let incoming = tokio_stream::once(Ok(connection));
        tokio::spawn(async move {
            if let Err(e) = urf::listen::serve(incoming, server).await {
                warn!(error = %e, "a connection handed over stopped");
            }
        });
    }

    async fn bind_clients(&self, listen: &Listen, service: &Service) -> io::Result<()> {
        let bound = urf::listen::bind(listen).await?;
        let at = bound.at()?;
        let mut listeners = Listeners::default();
        if let Listen::Tcp(at) = at {
            listeners.add("sessions", at);
        }
        listeners.publish(self.port_file.as_deref()).map_err(io::Error::other)?;
        info!(%at, "serving clients");
        let server = serving::clients(service, self.health.clone());
        tokio::spawn(async move {
            if let Err(e) = urf::listen::serve(bound.incoming(), server).await {
                warn!(error = %e, "the client socket stopped");
            }
        });
        Ok(())
    }
}
