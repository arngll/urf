// SPDX-License-Identifier: ISC

use std::io::{self, IoSlice};
use std::net::{IpAddr, SocketAddr};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::ConnectInfo;
use axum::response::Response;
use axum::{Extension, Router};
use hyper::server::conn::{http1, http2};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_util::either::Either;
use tokio_util::sync::CancellationToken;
use tower::ServiceBuilder;
use tower_http::timeout::RequestBodyTimeoutLayer;

use internet_utils::serve::{self, Full, MAX_FROM_ONE_ADDRESS, Place, Places};
use internet_utils::tls::{self, HandshakeError, NoStationCertificate, TlsError, TlsState};
use internet_utils::web::{NotAScheme, Scheme};
use urf::handover::Record;
use urf::hangup::Watch;
use urf::service::passing::Passed;
use urf::tcp::end_if_gone_or_unread;
use urf_config::Config;

use in_flight::{InFlight, Limits};

mod in_flight;

const HEAD_TIMEOUT: Duration = Duration::from_secs(60);

const BODY_TIMEOUT: Duration = Duration::from_secs(60);

const OPEN: Limits = Limits { to_ask: HEAD_TIMEOUT, to_read: serve::MOST_UNREAD };
const GOING_AWAY: Limits = Limits { to_ask: HEAD_TIMEOUT, to_read: HEAD_TIMEOUT };

const READY: usize = 16;

const DESCRIPTORS_OF_A_STREAM_AND_ITS_WATCH: usize = 2;
const DESCRIPTORS_OF_A_TERMINAL: usize = 3;
pub const DESCRIPTORS_EACH: usize =
    DESCRIPTORS_OF_A_STREAM_AND_ITS_WATCH + DESCRIPTORS_OF_A_TERMINAL;

const HTTP2: &[u8] = b"h2";
const HTTP1: &[u8] = b"http/1.1";

#[derive(Debug, thiserror::Error)]
pub enum CertificateError {
    #[error(transparent)]
    NoStationCertificate(#[from] NoStationCertificate),
    #[error("the certificate for {address}")]
    Unreadable { address: SocketAddr, source: TlsError },
}

pub struct Certificates(Vec<(SocketAddr, TlsState)>);

impl FromIterator<(SocketAddr, TlsState)> for Certificates {
    fn from_iter<I: IntoIterator<Item = (SocketAddr, TlsState)>>(presented: I) -> Self {
        let presented = presented.into_iter();
        Self(presented.map(|(at, tls)| (at, tls.offering(&[HTTP2, HTTP1]))).collect())
    }
}

impl Certificates {
    pub fn load(config: &Config) -> Result<Self, CertificateError> {
        let station = tls::files(config.tls.as_ref(), &config.storage.socket_dir());
        let http = config.services.as_ref().and_then(|services| services.http.as_ref());
        let mut certificates = Vec::new();
        for binding in http.into_iter().flat_map(|http| http.tcp.iter()) {
            let address = binding.addr;
            if let Some(files) = tls::presented(binding, station.as_ref())? {
                let presented = tls::load_from_pem(&files.cert, &files.key)
                    .map_err(|source| CertificateError::Unreadable { address, source })?;
                certificates.push((address, presented));
            }
        }
        Ok(certificates.into_iter().collect())
    }
}

fn presented_at<T>(bindings: &[(SocketAddr, T)], local: SocketAddr) -> Option<&T> {
    let ip = local.ip().to_canonical();
    let covers = |bound: IpAddr| match bound {
        IpAddr::V4(v4) if v4.is_unspecified() => ip.is_ipv4(),
        IpAddr::V6(v6) if v6.is_unspecified() => true,
        bound => bound.to_canonical() == ip,
    };
    bindings
        .iter()
        .filter(|(bound, _)| [0, local.port()].contains(&bound.port()) && covers(bound.ip()))
        .min_by_key(|(bound, _)| (bound.port() == 0, bound.ip().is_unspecified()))
        .map(|(_, presented)| presented)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arrived {
    pub local: SocketAddr,
    pub remote: SocketAddr,
    pub secure: bool,
}

#[derive(Debug, thiserror::Error)]
enum Refused {
    #[error(transparent)]
    NotAScheme(#[from] NotAScheme),
    #[error("not a TCP connection: {0}")]
    NotTcp(#[from] io::Error),
    #[error("{0} has no certificate to show")]
    NoCertificate(SocketAddr),
    #[error("{0}: {1}")]
    Handshake(SocketAddr, HandshakeError),
}

pub(crate) struct Connection {
    stream: serve::Connection,
    watch: Arc<Watch>,
    _place: Place,
}

impl Connection {
    pub(crate) async fn serve(
        self,
        arrived: Arrived,
        router: Router,
        stopping: CancellationToken,
    ) -> hyper::Result<()> {
        let agreed = match &self.stream {
            Either::Left(_) => None,
            Either::Right(secured) => secured.get_ref().1.alpn_protocol(),
        };
        let router = router.layer(Extension(self.watch.clone()));
        if agreed == Some(HTTP2) {
            serve_http2(self, arrived, router, stopping).await
        } else {
            serve_http1(self, arrived, router, stopping).await
        }
    }
}

impl AsyncRead for Connection {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
}

pub struct Connections(mpsc::Receiver<(Connection, Arrived)>);

impl Connections {
    pub fn new(passed: Passed, certificates: Certificates, most: usize) -> Self {
        let (ready, connections) = mpsc::channel(READY);
        tokio::spawn(admit(passed, Arc::new(certificates), most, ready));
        Self(connections)
    }

    pub(crate) async fn accept(&mut self) -> (Connection, Arrived) {
        match self.0.recv().await {
            Some(accepted) => accepted,
            None => std::future::pending().await,
        }
    }
}

fn pages(router: Router, arrived: Arrived) -> Router {
    router.layer(RequestBodyTimeoutLayer::new(BODY_TIMEOUT)).layer(Extension(ConnectInfo(arrived)))
}

pub(crate) async fn serve_http1<I>(
    stream: I,
    arrived: Arrived,
    router: Router,
    stopping: CancellationToken,
) -> hyper::Result<()>
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let service = TowerToHyperService::new(pages(router, arrived));
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEAD_TIMEOUT)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades();
    let mut connection = pin!(connection);
    tokio::select! {
        served = connection.as_mut() => return served,
        () = stopping.cancelled() => connection.as_mut().graceful_shutdown(),
    }
    connection.await
}

pub(crate) async fn serve_http2<I>(
    stream: I,
    arrived: Arrived,
    router: Router,
    stopping: CancellationToken,
) -> hyper::Result<()>
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let in_flight = InFlight::default();
    let answered = in_flight.clone();
    let service = ServiceBuilder::new()
        .map_response(move |response: Response| answered.counted(response))
        .service(pages(router, arrived));
    let connection = http2::Builder::new(in_flight.clone())
        .enable_connect_protocol()
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(service));
    let mut connection = pin!(connection);
    tokio::select! {
        served = connection.as_mut() => return served,
        () = stopping.cancelled() => {}
        () = in_flight.browser_is_late(OPEN) => {}
    }
    connection.as_mut().graceful_shutdown();
    tokio::select! {
        served = connection => served,
        () = in_flight.browser_is_late(GOING_AWAY) => Ok(()),
    }
}

async fn admit(
    mut passed: Passed,
    certificates: Arc<Certificates>,
    most: usize,
    ready: mpsc::Sender<(Connection, Arrived)>,
) {
    let mut places = Places::new(most);
    while let Some(record) = passed.next().await {
        let (stream, watch, arrived) = match taken(record) {
            Ok(taken) => taken,
            Err(e) => {
                log::warn!("closing a connection that stationd passed: {e}");
                continue;
            }
        };
        let remote = arrived.remote;
        let place = match places.admit(remote.ip()) {
            Ok(place) => place,
            Err(Full::InAll) => {
                log::warn!("closing a connection, because {most} are being served");
                continue;
            }
            Err(Full::FromOneAddress) => {
                log::warn!(
                    "closing a connection from {remote}, because {MAX_FROM_ONE_ADDRESS} from its \
                     address are being served"
                );
                continue;
            }
        };
        let (certificates, ready) = (certificates.clone(), ready.clone());
        tokio::spawn(async move {
            match opened(stream, arrived, &certificates).await {
                Ok(stream) => {
                    let connection = Connection { stream, watch: Arc::new(watch), _place: place };
                    let _ = ready.send((connection, arrived)).await;
                }
                Err(Refused::Handshake(browser, e)) => log::debug!("HTTPS: {browser}: {e}"),
                Err(e) => log::warn!("closing a connection that stationd passed: {e}"),
            }
        });
    }
}

fn taken(record: Record) -> Result<(TcpStream, Watch, Arrived), Refused> {
    let Record { number, connection } = record;
    let secure = match Scheme::try_from(number)? {
        Scheme::Http => false,
        Scheme::Https => true,
    };
    let stream = std::net::TcpStream::from(connection);
    stream.set_nonblocking(true)?;
    let stream = TcpStream::from_std(stream)?;
    let (local, remote) = (stream.local_addr()?, stream.peer_addr()?);
    end_if_gone_or_unread(&stream, serve::CLIENT_LIMITS)?;
    let watch = Watch::of(&stream)?;
    Ok((stream, watch, Arrived { local, remote, secure }))
}

async fn opened(
    stream: TcpStream,
    arrived: Arrived,
    certificates: &Certificates,
) -> Result<serve::Connection, Refused> {
    let Arrived { local, remote, secure } = arrived;
    if !secure {
        return Ok(Either::Left(stream));
    }
    let presented = presented_at(&certificates.0, local).ok_or(Refused::NoCertificate(local))?;
    let secured = tls::accept_within(presented.acceptor(), stream, tls::HANDSHAKE_TIMEOUT)
        .await
        .map_err(|e| Refused::Handshake(remote, e))?;
    Ok(Either::Right(secured))
}

#[cfg(test)]
mod tests;
