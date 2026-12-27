// SPDX-License-Identifier: ISC

//! Dialing a tonic service: `http://host:port`, or `unix:/path` for a
//! socket on this host.  [`Address`] is the parsed form.  A URI has a
//! scheme and a host, so attaching cannot fail for lack of one.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::UnixStream;
use tokio_util::sync::CancellationToken;
use tonic::transport::{Channel, Endpoint, Error, Uri};

pub const REPLY: Duration = Duration::from_secs(5);

const UNIX_URI: &str = "http://unix.socket";

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum Malformed {
    #[error("{0}")]
    Uri(String),
    #[error("expected http://host:port or unix:/path")]
    Incomplete,
    #[error("{0}: expected http://host:port or https://host:port")]
    Scheme(String),
}

/// Where a service is: a URL to dial over TCP, or a Unix domain socket
/// on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    Tcp { scheme: http::uri::Scheme, authority: http::uri::Authority },
    Unix(PathBuf),
}

impl Address {
    /// The URI to dial a TCP address at: its scheme and authority, with the
    /// root path.
    fn tcp_uri(scheme: &http::uri::Scheme, authority: &http::uri::Authority) -> Uri {
        Uri::builder()
            .scheme(scheme.clone())
            .authority(authority.clone())
            .path_and_query("/")
            .build()
            .expect("a scheme, an authority and the root path are a URI")
    }

    pub fn endpoint(&self) -> Endpoint {
        match self {
            Self::Tcp { scheme, authority } => Endpoint::from(Self::tcp_uri(scheme, authority)),
            // Nothing uses this URI, but HTTP/2 requires an authority.
            Self::Unix(_) => Endpoint::from_static(UNIX_URI),
        }
    }
}

impl FromStr for Address {
    type Err = Malformed;

    fn from_str(s: &str) -> Result<Self, Malformed> {
        let s = s.trim();
        if let Some(path) = s.strip_prefix("unix:") {
            if path.is_empty() {
                return Err(Malformed::Incomplete);
            }
            return Ok(Self::Unix(path.into()));
        }
        let uri: Uri =
            s.parse().map_err(|e: http::uri::InvalidUri| Malformed::Uri(e.to_string()))?;
        let parts = uri.into_parts();
        let (Some(scheme), Some(authority)) = (parts.scheme, parts.authority) else {
            return Err(Malformed::Incomplete);
        };
        if scheme != http::uri::Scheme::HTTP && scheme != http::uri::Scheme::HTTPS {
            return Err(Malformed::Scheme(scheme.to_string()));
        }
        Ok(Self::Tcp { scheme, authority })
    }
}

impl From<std::net::SocketAddr> for Address {
    fn from(at: std::net::SocketAddr) -> Self {
        Self::Tcp {
            scheme: http::uri::Scheme::HTTP,
            authority: at.to_string().parse().expect("a socket address is an authority"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketPath(PathBuf);

#[derive(Debug, thiserror::Error, Clone, Copy, PartialEq, Eq)]
#[error("expected /path or unix:/path")]
pub struct NotASocketPath;

impl SocketPath {
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, NotASocketPath> {
        let path = path.into();
        if path.as_os_str().is_empty() { Err(NotASocketPath) } else { Ok(Self(path)) }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl FromStr for SocketPath {
    type Err = NotASocketPath;

    fn from_str(s: &str) -> Result<Self, NotASocketPath> {
        match s.strip_prefix("unix:") {
            Some(path) => Self::new(path),
            None if s.starts_with('/') => Self::new(s),
            None => Err(NotASocketPath),
        }
    }
}

impl fmt::Display for SocketPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unix:{}", self.0.display())
    }
}

impl From<SocketPath> for Address {
    fn from(SocketPath(path): SocketPath) -> Self {
        Self::Unix(path)
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tcp { scheme, authority } => write!(f, "{scheme}://{authority}"),
            Self::Unix(path) => write!(f, "unix:{}", path.display()),
        }
    }
}

fn packet(
    path: PathBuf,
) -> impl tower::Service<Uri, Response = TokioIo<UnixStream>, Error = std::io::Error, Future: Send>
+ Clone
+ Send
+ 'static {
    tower::service_fn(move |_: Uri| {
        let path = path.clone();
        async move { UnixStream::connect(path).await.map(TokioIo::new) }
    })
}

pub(crate) fn once<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    stream: S,
) -> impl tower::Service<Uri, Response = TokioIo<S>, Error = std::io::Error, Future: Send>
+ Clone
+ Send
+ 'static {
    let unused = Arc::new(Mutex::new(Some(stream)));
    tower::service_fn(move |_: Uri| {
        let stream = unused.lock().ok().and_then(|mut unused| unused.take());
        async move {
            stream
                .map(TokioIo::new)
                .ok_or_else(|| std::io::Error::other("the connection has ended"))
        }
    })
}

struct Until(CancellationToken);

impl<F: Future<Output = ()> + Send + 'static> hyper::rt::Executor<F> for Until {
    fn execute(&self, task: F) {
        tokio::spawn(self.0.clone().run_until_cancelled_owned(task));
    }
}

pub fn over(stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static) -> Channel {
    Endpoint::from_static(UNIX_URI).connect_with_connector_lazy(once(stream))
}

/// A channel to the service at `address`.
pub async fn dial(address: &Address) -> Result<Channel, Error> {
    let endpoint = address.endpoint();
    match address {
        Address::Tcp { .. } => endpoint.connect().await,
        Address::Unix(path) => endpoint.connect_with_connector(packet(path.clone())).await,
    }
}

pub fn dial_lazy(address: &Address) -> Channel {
    connect_lazy(address, &address.endpoint())
}

pub fn dial_lazy_within(address: &Address, within: Duration) -> Channel {
    connect_lazy(address, &address.endpoint().timeout(within))
}

pub fn dial_lazy_until(address: &Address, over: CancellationToken) -> Channel {
    connect_lazy(address, &address.endpoint().executor(Until(over)))
}

pub fn connect_lazy(address: &Address, endpoint: &Endpoint) -> Channel {
    match address {
        Address::Tcp { .. } => endpoint.connect_lazy(),
        Address::Unix(path) => endpoint.connect_with_connector_lazy(packet(path.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<Address, Malformed> {
        s.parse()
    }

    #[test]
    fn an_address_names_a_scheme_and_a_host() {
        let address = parse(" http://127.0.0.1:50052 ").unwrap();
        assert_eq!(address.to_string(), "http://127.0.0.1:50052");
        assert!(
            matches!(&address, Address::Tcp { authority, .. } if authority.port_u16() == Some(50052))
        );
        let Address::Tcp { scheme, authority } = &address else { panic!("{address:?}") };
        assert_eq!(Address::tcp_uri(scheme, authority).to_string(), "http://127.0.0.1:50052/");
        assert_eq!(parse("http://packetd:1/").unwrap().to_string(), "http://packetd:1");
        assert_eq!(parse("https://packetd:1").unwrap().to_string(), "https://packetd:1");
    }

    #[test]
    fn what_is_not_an_endpoint_is_refused_and_says_why() {
        assert_eq!(
            parse("not an endpoint").unwrap_err(),
            Malformed::Uri("invalid uri character".to_owned())
        );
        assert_eq!(parse("127.0.0.1:50052").unwrap_err(), Malformed::Incomplete);
        assert_eq!(parse("/sessions").unwrap_err(), Malformed::Incomplete);
        assert_eq!(parse("unix:").unwrap_err(), Malformed::Incomplete);
        assert_eq!(parse("").unwrap_err(), Malformed::Uri("empty string".to_owned()));
    }

    #[test]
    fn a_scheme_other_than_http_is_refused() {
        assert_eq!(parse("ftp://packetd:1").unwrap_err(), Malformed::Scheme("ftp".to_owned()));
        assert_eq!(
            Malformed::Scheme("ftp".to_owned()).to_string(),
            "ftp: expected http://host:port or https://host:port"
        );
    }

    #[test]
    fn an_address_may_be_a_socket_path() {
        let address = parse("unix:/run/packetd/sessions.sock").unwrap();
        assert_eq!(address, Address::Unix("/run/packetd/sessions.sock".into()));
        assert_eq!(address.to_string(), "unix:/run/packetd/sessions.sock");
    }

    #[test]
    fn a_socket_path_is_a_unix_domain_address_and_nothing_else() {
        let socket: SocketPath = "/run/packetd-control/control.sock".parse().unwrap();
        assert_eq!(socket.path(), Path::new("/run/packetd-control/control.sock"));
        assert_eq!(socket.to_string(), "unix:/run/packetd-control/control.sock");
        assert_eq!(socket.to_string().parse(), Ok(socket.clone()));
        assert_eq!(
            Address::from(socket),
            Address::Unix("/run/packetd-control/control.sock".into())
        );
        for refused in ["", "unix:", "http://127.0.0.1:50053", "127.0.0.1:50053", "control.sock"] {
            assert_eq!(refused.parse::<SocketPath>(), Err(NotASocketPath), "{refused}");
        }
        assert_eq!(NotASocketPath.to_string(), "expected /path or unix:/path");
    }

    #[test]
    fn a_socket_address_is_dialed_over_http() {
        let v4: std::net::SocketAddr = "127.0.0.1:60053".parse().unwrap();
        assert_eq!(Address::from(v4).to_string(), "http://127.0.0.1:60053");
        let v6: std::net::SocketAddr = "[::1]:60053".parse().unwrap();
        assert_eq!(Address::from(v6).to_string(), "http://[::1]:60053");
    }

    #[tokio::test]
    async fn a_request_that_is_not_answered_in_the_time_given_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("station");
        let _silent = tokio::net::UnixListener::bind(&path).unwrap();
        let channel = dial_lazy_within(&Address::Unix(path), Duration::from_millis(200));
        let mut station = station_api::v1::station_client::StationClient::new(channel);
        let status = station.started(station_api::v1::StartedRequest {}).await.unwrap_err();
        assert_eq!((status.code(), status.message()), (tonic::Code::Cancelled, "Timeout expired"));
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        fn address() -> impl Strategy<Value = Address> {
            let host = prop_oneof![
                any::<std::net::Ipv4Addr>().prop_map(|ip| ip.to_string()),
                any::<std::net::Ipv6Addr>().prop_map(|ip| format!("[{ip}]")),
                "[a-z][a-z0-9-]{0,10}(\\.[a-z][a-z0-9-]{0,10}){0,2}",
            ];
            prop_oneof![
                (prop_oneof![Just("http"), Just("https")], host, any::<u16>()).prop_map(
                    |(scheme, host, port)| parse(&format!("{scheme}://{host}:{port}")).unwrap()
                ),
                "[^\\s]+".prop_map(|path| Address::Unix(path.into())),
            ]
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn an_address_parses_back(address in address()) {
                prop_assert_eq!(parse(&address.to_string()), Ok(address));
            }

            #[test]
            fn a_socket_path_parses_back(path in "(?s).{1,20}") {
                let socket = SocketPath::new(path).unwrap();
                prop_assert_eq!(socket.to_string().parse(), Ok(socket));
            }

            #[test]
            fn any_text_is_an_address_or_is_refused(text in any::<String>()) {
                if let Ok(address) = parse(&text) {
                    prop_assert_eq!(parse(&address.to_string()), Ok(address));
                }
            }
        }
    }
}
