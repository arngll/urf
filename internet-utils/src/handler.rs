// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::fmt::Display;
use std::fs::File;
use std::future::Future;
use std::net::SocketAddr;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::str::FromStr;

use kdl::KdlDocument;
use tokio::net::TcpStream;
use tokio_rustls::server::TlsStream;
use tokio_util::either::Either;
use tokio_util::sync::CancellationToken;

use crate::serve::{self, Connection};
use crate::tls::{self, HandshakeError, TlsError, TlsState};
use urf::hangup::Watch;
use urf::shutdown::Signals;
use urf::station;
use urf::stationd::variables::{CONFIG, PROTOCOL, STANZA, STATION};
use urf::tcp::end_if_gone_or_unread;
use urf::telemetry::{TelemetryConfig, TelemetryError, TelemetryGuard};
use urf_config::services::TlsConfig;

const REMOTE_ADDRESS: &str = "URF_REMOTE_ADDRESS";
const LOCAL_ADDRESS: &str = "URF_LOCAL_ADDRESS";
const TLS: &str = "URF_TLS";
const TLS_CERT: &str = "URF_TLS_CERT";
const TLS_KEY: &str = "URF_TLS_KEY";

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::EnumString)]
#[strum(serialize_all = "lowercase")]
pub enum Protocol {
    Finger,
    Ftp,
    Imap,
    Nntp,
    Pop3,
    Relay,
    Smtp,
    Ssh,
    Telnet,
    Ttylink,
}

impl Protocol {
    pub fn tls_starts(self) -> Starts {
        match self {
            Self::Ftp => Starts::OnRequest,
            Self::Finger
            | Self::Imap
            | Self::Nntp
            | Self::Pop3
            | Self::Relay
            | Self::Smtp
            | Self::Ssh
            | Self::Telnet
            | Self::Ttylink => Starts::Immediately,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::EnumString)]
#[strum(serialize_all = "kebab-case")]
pub enum Starts {
    Immediately,
    OnRequest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tls {
    pub starts: Starts,
    pub files: TlsConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Given {
    pub protocol: Protocol,
    pub station: station::Id,
    pub remote: SocketAddr,
    pub local: SocketAddr,
    pub config: PathBuf,
    pub stanza: String,
    pub tls: Option<Tls>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VariableError {
    #[error("{0} is not set")]
    Missing(&'static str),
    #[error("{name} is {value:?}: {reason}")]
    Malformed { name: &'static str, value: OsString, reason: String },
}

impl VariableError {
    fn malformed(name: &'static str, value: impl Into<OsString>, reason: impl Display) -> Self {
        Self::Malformed { name, value: value.into(), reason: reason.to_string() }
    }
}

struct Variables<F>(F);

impl<F: Fn(&str) -> Option<OsString>> Variables<F> {
    fn value(&self, name: &'static str) -> Result<OsString, VariableError> {
        (self.0)(name).ok_or(VariableError::Missing(name))
    }

    fn text(&self, name: &'static str) -> Result<String, VariableError> {
        self.value(name)?
            .into_string()
            .map_err(|value| VariableError::malformed(name, value, "not UTF-8"))
    }

    fn parsed<T: FromStr<Err: Display>>(&self, name: &'static str) -> Result<T, VariableError> {
        let text = self.text(name)?;
        text.parse().map_err(|e| VariableError::malformed(name, &text, e))
    }

    fn station(&self) -> Result<station::Id, VariableError> {
        let text = self.text(STATION)?;
        text.parse::<station::Id>().map_err(|e| VariableError::malformed(STATION, &text, e))
    }

    fn tls(&self) -> Result<Option<Tls>, VariableError> {
        if (self.0)(TLS).is_none() {
            return Ok(None);
        }
        let files =
            TlsConfig { cert: self.value(TLS_CERT)?.into(), key: self.value(TLS_KEY)?.into() };
        Ok(Some(Tls { starts: self.parsed(TLS)?, files }))
    }
}

impl Given {
    pub fn from_variables(get: impl Fn(&str) -> Option<OsString>) -> Result<Self, VariableError> {
        let variables = Variables(get);
        Ok(Self {
            protocol: variables.parsed(PROTOCOL)?,
            station: variables.station()?,
            remote: variables.parsed(REMOTE_ADDRESS)?,
            local: variables.parsed(LOCAL_ADDRESS)?,
            config: variables.value(CONFIG)?.into(),
            stanza: variables.text(STANZA)?,
            tls: variables.tls()?,
        })
    }

    pub fn variables(&self) -> Vec<(&'static str, OsString)> {
        let Self { protocol, station, remote, local, config, stanza, tls } = self;
        let mut variables = vec![
            (PROTOCOL, protocol.to_string().into()),
            (STATION, station.to_string().into()),
            (REMOTE_ADDRESS, remote.to_string().into()),
            (LOCAL_ADDRESS, local.to_string().into()),
            (CONFIG, config.into()),
            (STANZA, stanza.into()),
        ];
        if let Some(Tls { starts, files }) = tls {
            variables.extend([
                (TLS, starts.to_string().into()),
                (TLS_CERT, (&files.cert).into()),
                (TLS_KEY, (&files.key).into()),
            ]);
        }
        variables
    }

    pub fn settings(&self) -> Result<KdlDocument, VariableError> {
        urf::service::stanza(&self.protocol.to_string(), &self.stanza)
            .map_err(|e| VariableError::malformed(STANZA, &self.stanza, e))
    }
}

struct Presented {
    starts: Starts,
    state: TlsState,
}

impl Presented {
    fn load(tls: &Tls) -> Result<Self, TlsError> {
        let state = tls::load_from_pem(&tls.files.cert, &tls.files.key)?;
        Ok(Self { starts: tls.starts, state })
    }
}

pub enum Opened {
    Plain { stream: TcpStream, upgrade: Option<TlsState> },
    Secured(Box<TlsStream<TcpStream>>),
}

impl Opened {
    pub fn into_watched(self) -> std::io::Result<(Connection, impl Future<Output = ()> + Send)> {
        let watch = match &self {
            Self::Plain { stream, upgrade: _ } => Watch::of(stream),
            Self::Secured(stream) => Watch::of(stream.get_ref().0),
        }?;
        Ok((self.into_connection(), async move { watch.hung_up().await }))
    }

    pub fn into_connection(self) -> Connection {
        match self {
            Self::Plain { stream, upgrade: _ } => Either::Left(stream),
            Self::Secured(stream) => Either::Right(*stream),
        }
    }
}

async fn opened(stream: TcpStream, tls: Option<Presented>) -> Result<Opened, HandshakeError> {
    match tls {
        None => Ok(Opened::Plain { stream, upgrade: None }),
        Some(Presented { starts: Starts::OnRequest, state }) => {
            Ok(Opened::Plain { stream, upgrade: Some(state) })
        }
        Some(Presented { starts: Starts::Immediately, state }) => {
            tls::accept_within(state.acceptor(), stream, tls::HANDSHAKE_TIMEOUT)
                .await
                .map(|stream| Opened::Secured(Box::new(stream)))
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot install the signal handlers")]
    Signals(#[source] std::io::Error),
    #[error(transparent)]
    Variable(#[from] VariableError),
    #[error("cannot start logging")]
    Telemetry(#[from] TelemetryError),
    #[error("cannot take the connection on descriptor 0")]
    Connection(#[source] std::io::Error),
    #[error("cannot load the certificate")]
    Tls(#[from] TlsError),
    #[error("cannot reach stationd")]
    Station(#[from] urf::stationd::Error),
}

pub struct Handler {
    pub given: Given,
    pub settings: KdlDocument,
    pub station: urf::stationd::Socket,
    pub stop: CancellationToken,
    stream: TcpStream,
    tls: Option<Presented>,
    signals: Signals,
    _telemetry: TelemetryGuard,
}

impl Handler {
    pub async fn started() -> Result<Self, Error> {
        let signals = Signals::register().map_err(Error::Signals)?;
        let given = Given::from_variables(|name| std::env::var_os(name))?;
        let telemetry = urf::telemetry::init_to_stderr(
            &given.protocol.to_string(),
            &TelemetryConfig::default(),
        )?;
        let stream = inherited_connection().map_err(Error::Connection)?;
        let settings = given.settings()?;
        let tls = given.tls.as_ref().map(Presented::load).transpose()?;
        let station = urf::stationd::Socket::inherited().await?;
        let stop = CancellationToken::new();
        Ok(Self { given, settings, station, stop, stream, tls, signals, _telemetry: telemetry })
    }

    pub async fn serve<F, Fut, E>(self, conversation: F)
    where
        F: FnOnce(Opened) -> Fut,
        Fut: Future<Output = Result<(), E>>,
        E: Display,
    {
        let stop = self.stop.clone();
        self.serve_until_stopped(|opened| async move {
            stop.run_until_cancelled(conversation(opened)).await.unwrap_or(Ok(()))
        })
        .await;
    }

    pub async fn serve_until_stopped<F, Fut, E>(self, conversation: F)
    where
        F: FnOnce(Opened) -> Fut,
        Fut: Future<Output = Result<(), E>>,
        E: Display,
    {
        let Self { given, stop, stream, tls, signals, _telemetry, .. } = self;
        let remote = given.remote;
        let served = async {
            let opened = match stop.run_until_cancelled(opened(stream, tls)).await {
                Some(Ok(opened)) => opened,
                Some(Err(e)) => {
                    log::debug!("{remote}: {e}");
                    return;
                }
                None => return,
            };
            if let Err(e) = conversation(opened).await {
                log::debug!("{remote}: {e}");
            }
        };
        let asked = async {
            signals.received().await;
            log::info!("{remote}: asked to stop");
            stop.cancel();
            std::future::pending().await
        };
        tokio::select! {
            () = served => {}
            () = asked => {}
        }
    }
}

fn inherited_connection() -> std::io::Result<TcpStream> {
    let connection = std::io::stdin().as_fd().try_clone_to_owned()?;
    let nowhere = File::options().read(true).write(true).open("/dev/null")?;
    rustix::stdio::dup2_stdin(&nowhere)?;
    rustix::stdio::dup2_stdout(&nowhere)?;
    let stream = std::net::TcpStream::from(connection);
    stream.local_addr()?;
    end_if_gone_or_unread(&stream, serve::CLIENT_LIMITS)?;
    rustix::net::sockopt::set_socket_oobinline(&stream, true)?;
    stream.set_nonblocking(true)?;
    TcpStream::from_std(stream)
}

#[cfg(test)]
mod tests;
