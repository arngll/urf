// SPDX-License-Identifier: ISC

use std::io;

use camino::Utf8PathBuf;
use tokio::sync::OnceCell;
use tonic_health::server::HealthReporter;
use tracing::{info, warn};
use urf::listen::Listen;
use urf::port_file::Listeners;
use urf::wire::station::Step;

use super::service::Service;
use super::serving;

pub(crate) struct ClientSocket {
    listen: Option<Listen>,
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
    pub(crate) fn at(listen: Option<Listen>, health: HealthReporter) -> Self {
        Self { listen, health, port_file: None, served: OnceCell::new() }
    }

    pub(crate) fn with_port_file(self, port_file: Option<Utf8PathBuf>) -> Self {
        Self { port_file, ..self }
    }

    pub(super) fn is_served(&self) -> bool {
        self.served.initialized()
    }

    pub(super) async fn serve(&self, service: &Service) -> Result<Step, NotServed> {
        let listen = self.listen.as_ref().ok_or(NotServed::NotConfigured)?;
        let mut step = Step::TakenBefore;
        let bound = self.served.get_or_try_init(async || {
            step = Step::Taken;
            self.bind(listen, service).await
        });
        bound.await.map_err(|why| NotServed::NotBound { at: listen.clone(), why })?;
        Ok(step)
    }

    async fn bind(&self, listen: &Listen, service: &Service) -> io::Result<()> {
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
