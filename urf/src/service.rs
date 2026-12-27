// SPDX-License-Identifier: ISC

use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use kdl::KdlDocument;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio_util::sync::CancellationToken;
use tonic::Status;
use tonic::transport::server::Router;

use crate::listen::Bound;
use crate::packet::wire::Malformed;
use crate::shutdown::{Asked, Signals};
use crate::stationd::{self, descriptors};
use crate::telemetry::{TelemetryConfig, TelemetryError, TelemetryGuard};

pub mod passing;
#[cfg(any(test, feature = "test-util"))]
pub mod testing;

const FINISH: Duration = Duration::from_secs(1);

static TAKEN: AtomicBool = AtomicBool::new(false);
static PASSED_TAKEN: AtomicBool = AtomicBool::new(false);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot install the signal handlers")]
    Signals(#[source] std::io::Error),
    #[error("cannot start logging")]
    Telemetry(#[from] TelemetryError),
    #[error("cannot read the configuration from standard input")]
    Stanza(#[source] std::io::Error),
    #[error("the configuration on standard input is not KDL")]
    NotKdl(#[source] crate::kdl::Error),
    #[error("a socket that stationd passed was taken already")]
    Taken,
    #[error("descriptor {listener} is not a listening socket", listener = descriptors::LISTENER)]
    NotAListener(#[source] std::io::Error),
    #[error("descriptor {passed} is not a socket", passed = descriptors::PASSED)]
    NotASocket(#[source] std::io::Error),
    #[error("cannot reach stationd")]
    Station(#[from] stationd::Error),
    #[error("cannot serve")]
    Serve(#[from] tonic::transport::Error),
}

pub struct Service {
    pub stanza: KdlDocument,
    pub station: stationd::Socket,
    listener: Bound,
    until: Until,
    _telemetry: TelemetryGuard,
}

pub struct Program {
    pub stanza: KdlDocument,
    pub station: stationd::Socket,
    until: Until,
    _telemetry: TelemetryGuard,
}

pub struct Until {
    pub station: stationd::Socket,
    signals: Signals,
    watched: AsyncFd<OwnedFd>,
}

impl Until {
    pub async fn attached(signals: Signals) -> Result<Self, stationd::Error> {
        let station = stationd::inherited_descriptor()?;
        let watched = station.try_clone().map_err(stationd::Error::Watch)?;
        let station = stationd::Socket::over(station).await?;
        // SAFETY: `watched` is an open `OwnedFd` that we give to the `AsyncFd`,
        // so it stays open as long as the `AsyncFd` does and always names the
        // same socket.
        let watched = unsafe { AsyncFd::register_with_interest(watched, Interest::READABLE) }
            .map_err(|e| stationd::Error::Watch(e.into()))?;
        Ok(Self { station, signals, watched })
    }

    pub async fn told_to_stop(&mut self) {
        let asked = async { while self.signals.next().await != Asked::Stop {} };
        tokio::select! {
            () = asked => log::info!("asked to stop"),
            () = closed(&self.watched) => log::warn!("the station socket has closed; stopping"),
        }
    }
}

impl Program {
    pub async fn started(name: &str) -> Result<Self, Error> {
        let signals = Signals::register().map_err(Error::Signals)?;
        let telemetry = crate::telemetry::init(name, &TelemetryConfig::default())?;
        Self::attached(name, signals, telemetry).await
    }

    async fn attached(
        name: &str,
        signals: Signals,
        telemetry: TelemetryGuard,
    ) -> Result<Self, Error> {
        let until = Until::attached(signals).await?;
        let text = std::io::read_to_string(std::io::stdin()).map_err(Error::Stanza)?;
        let stanza = stanza(name, &text).map_err(Error::NotKdl)?;
        Ok(Self { stanza, station: until.station.clone(), until, _telemetry: telemetry })
    }

    pub async fn told_to_stop(&mut self) {
        self.until.told_to_stop().await;
    }
}

impl Service {
    pub async fn started(name: &str) -> Result<Self, Error> {
        let signals = Signals::register().map_err(Error::Signals)?;
        let telemetry = crate::telemetry::init(name, &TelemetryConfig::default())?;
        let listener = inherited_listener()?;
        let Program { stanza, station, until, _telemetry } =
            Program::attached(name, signals, telemetry).await?;
        Ok(Self { stanza, station, listener, until, _telemetry })
    }

    pub fn passed(&self) -> Result<passing::Passed, Error> {
        if PASSED_TAKEN.swap(true, Ordering::SeqCst) {
            return Err(Error::Taken);
        }
        // SAFETY: We rely on the program having been started with a socket as
        // descriptor 5, which is how stationd starts a service that takes
        // descriptors. Nothing here establishes that 5 is open, or that
        // nothing else in the program owns it. `PASSED_TAKEN` keeps us from
        // making a second `OwnedFd` for it.
        let socket = UnixStream::from(unsafe { OwnedFd::from_raw_fd(descriptors::PASSED) });
        descriptors::keep(&socket).map_err(Error::NotASocket)?;
        socket.peer_addr().map_err(Error::NotASocket)?;
        passing::Passed::over(socket.into()).map_err(Error::NotASocket)
    }

    pub async fn serve(self, router: Router) -> Result<(), Error> {
        self.serve_and_finish(router, std::future::ready(())).await
    }

    pub async fn serve_and_finish(
        mut self,
        router: Router,
        finishing: impl Future<Output = ()>,
    ) -> Result<(), Error> {
        let finish = CancellationToken::new();
        let serving = router.serve_with_incoming_shutdown(
            self.listener.incoming(),
            finish.clone().cancelled_owned(),
        );
        tokio::pin!(serving);
        tokio::select! {
            served = &mut serving => return Ok(served?),
            () = async {
                self.until.told_to_stop().await;
                finishing.await;
            } => {}
        }
        finish.cancel();
        match tokio::time::timeout(FINISH, serving).await {
            Ok(served) => Ok(served?),
            Err(_) => Ok(()),
        }
    }
}

pub struct Inherited {
    pub station: OwnedFd,
    pub listener: Option<OwnedFd>,
    pub passed: Option<OwnedFd>,
}

pub fn pass(inherited: Inherited, command: &mut Command) -> std::io::Result<()> {
    let Inherited { station, listener, passed } = inherited;
    let sockets = [
        Some((descriptors::STATION, station)),
        listener.map(|listener| (descriptors::LISTENER, listener)),
        passed.map(|passed| (descriptors::PASSED, passed)),
    ];
    descriptors::pass(sockets.into_iter().flatten(), command)
}

fn inherited_listener() -> Result<Bound, Error> {
    descriptors::check(descriptors::LISTENER).map_err(Error::NotAListener)?;
    if TAKEN.swap(true, Ordering::SeqCst) {
        return Err(Error::Taken);
    }
    // SAFETY: We rely on the program having been started with its listening
    // socket as descriptor 4, which is how stationd starts a service. Nothing
    // here establishes that 4 is open, or that nothing else in the program
    // owns it. `TAKEN` keeps us from making a second `OwnedFd` for it.
    let listener = UnixListener::from(unsafe { OwnedFd::from_raw_fd(descriptors::LISTENER) });
    descriptors::keep(&listener).map_err(Error::NotAListener)?;
    let address = listener.local_addr().map_err(Error::NotAListener)?;
    let path = address.as_pathname().unwrap_or(std::path::Path::new("")).to_owned();
    listener.set_nonblocking(true).map_err(Error::NotAListener)?;
    let listener = tokio::net::UnixListener::from_std(listener).map_err(Error::NotAListener)?;
    Ok(Bound::Unix(listener, path))
}

pub fn stanza(name: &str, text: &str) -> Result<KdlDocument, crate::kdl::Error> {
    let document = crate::kdl::parsed(text)?;
    Ok(crate::kdl::kdl_children(&document, name).cloned().unwrap_or_default())
}

pub fn well_formed<T>(read: Result<T, Malformed>) -> Result<T, Status> {
    read.map_err(|malformed| Status::invalid_argument(malformed.to_string()))
}

pub async fn asked<S, T, E>(
    store: &S,
    refusal: impl FnOnce(&E) -> Status,
    ask: impl FnOnce(&S) -> Result<T, E> + Send + 'static,
) -> Result<T, Status>
where
    S: Clone + Send + 'static,
    T: Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    let store = store.clone();
    match tokio::task::spawn_blocking(move || ask(&store)).await {
        Ok(answered) => answered.map_err(|e| {
            log::debug!("refused: {e}");
            refusal(&e)
        }),
        Err(e) => Err(Status::internal(e.to_string())),
    }
}

async fn closed(station: &AsyncFd<OwnedFd>) {
    while let Ok(mut ready) = station.readable().await {
        if ready.ready().is_read_closed() {
            return;
        }
        ready.clear_ready();
    }
}

#[cfg(test)]
mod tests;
