// SPDX-License-Identifier: MIT

//! Where a service is served: a TCP address, or a Unix domain socket
//! for a client on the same host.  The modem binaries listen for ukza
//! this way, and ukza serves the session interface this way.

use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpStream, UnixStream};
use tokio_stream::wrappers::{TcpListenerStream, UnixListenerStream};
use tokio_stream::{Stream, StreamExt};

/// A `--listen` argument: `host:port`, or a socket path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listen {
    /// A TCP socket at this address.
    Tcp(SocketAddr),
    /// A unix socket at this path.
    Unix(PathBuf),
}

impl std::str::FromStr for Listen {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if let Some(path) = text.strip_prefix("unix:") {
            return Ok(Self::Unix(path.into()));
        }
        if text.contains('/') {
            return Ok(Self::Unix(text.into()));
        }
        text.parse::<SocketAddr>().map(Self::Tcp).map_err(|_| {
            format!("'{text}' is not host:port or a socket path (a path has a slash in it)")
        })
    }
}

impl std::fmt::Display for Listen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tcp(addr) => addr.fmt(f),
            Self::Unix(path) => write!(f, "unix:{}", path.display()),
        }
    }
}

/// A listener that is bound, and so knows where it is.
///
/// Binding is what turns a `Listen` into an address: one that names
/// port 0 asks the kernel for a free port, and only the bound socket
/// can say which it was given.
pub enum Bound {
    /// A TCP socket.
    Tcp(tokio::net::TcpListener),
    /// A unix socket, at the path it was bound to.
    Unix(tokio::net::UnixListener, PathBuf),
}

impl Bound {
    /// Where it is listening, as a client must reach it.
    pub fn at(&self) -> io::Result<Listen> {
        match self {
            Self::Tcp(listener) => listener.local_addr().map(Listen::Tcp),
            Self::Unix(_, path) => Ok(Listen::Unix(path.clone())),
        }
    }

    /// The connections accepted here, as they arrive, each numbered.
    ///
    /// Nagle is off on each TCP one, as `Server::builder().serve()`
    /// would have it: a modem's frames and a session's data are
    /// small, and latency is their cost.
    pub fn incoming(self) -> Pin<Box<dyn Stream<Item = io::Result<Socket>> + Send + 'static>> {
        let mut accepted = 0u64;
        let mut socket = move |io: Io| {
            accepted += 1;
            Socket {
                connection: Connection(accepted),
                io,
            }
        };
        match self {
            Self::Tcp(listener) => {
                Box::pin(TcpListenerStream::new(listener).map(move |accepted| {
                    let tcp = accepted?;
                    tcp.set_nodelay(true)?;
                    Ok(socket(Io::Tcp(tcp)))
                }))
            }
            Self::Unix(listener, _) => Box::pin(
                UnixListenerStream::new(listener)
                    .map(move |accepted| accepted.map(|unix| socket(Io::Unix(unix)))),
            ),
        }
    }
}

/// A client's connection to a service, as the requests on it see it.
///
/// Numbered by the listener as it accepts, from 1, so that two
/// connections are told apart whatever kind of socket they are on: a
/// Unix socket's peer has no address, and two peers over one had
/// none between them.  tonic puts it in every request's extensions,
/// from [`Socket`]'s connect info, and [`connection_of`] reads it
/// back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Connection(u64);

impl From<u64> for Connection {
    fn from(number: u64) -> Self {
        Self(number)
    }
}

impl std::fmt::Display for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// The connection a request came in on.
///
/// A request that has none is the framework's fault, not the client's,
/// and is refused as such.
// tonic's Status is large; it is the shape of the interface.
#[allow(clippy::result_large_err)]
pub fn connection_of<T>(request: &tonic::Request<T>) -> Result<Connection, tonic::Status> {
    request
        .extensions()
        .get::<Connection>()
        .copied()
        .ok_or_else(|| tonic::Status::internal("a request from no connection"))
}

/// A connection accepted where a service is served, of whichever
/// kind the listener was.
pub struct Socket {
    connection: Connection,
    io: Io,
}

enum Io {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl tonic::transport::server::Connected for Socket {
    type ConnectInfo = Connection;

    fn connect_info(&self) -> Connection {
        self.connection
    }
}

impl AsyncRead for Socket {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut self.get_mut().io {
            Io::Tcp(socket) => Pin::new(socket).poll_read(cx, buf),
            Io::Unix(socket) => Pin::new(socket).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Socket {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut self.get_mut().io {
            Io::Tcp(socket) => Pin::new(socket).poll_write(cx, buf),
            Io::Unix(socket) => Pin::new(socket).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().io {
            Io::Tcp(socket) => Pin::new(socket).poll_flush(cx),
            Io::Unix(socket) => Pin::new(socket).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().io {
            Io::Tcp(socket) => Pin::new(socket).poll_shutdown(cx),
            Io::Unix(socket) => Pin::new(socket).poll_shutdown(cx),
        }
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        match &mut self.get_mut().io {
            Io::Tcp(socket) => Pin::new(socket).poll_write_vectored(cx, bufs),
            Io::Unix(socket) => Pin::new(socket).poll_write_vectored(cx, bufs),
        }
    }

    fn is_write_vectored(&self) -> bool {
        match &self.io {
            Io::Tcp(socket) => socket.is_write_vectored(),
            Io::Unix(socket) => socket.is_write_vectored(),
        }
    }
}

/// Bind where `listen` says, without serving anything yet.
pub async fn bind(listen: &Listen) -> io::Result<Bound> {
    match listen {
        Listen::Tcp(addr) => tokio::net::TcpListener::bind(addr).await.map(Bound::Tcp),
        Listen::Unix(path) => {
            if path.exists() {
                std::fs::remove_file(path)?;
            }
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            tokio::net::UnixListener::bind(path).map(|l| Bound::Unix(l, path.clone()))
        }
    }
}

/// Serve `router` on the connections `incoming` accepts: a bound
/// listener's, or those wrapped by whoever wants to see them.
pub async fn serve<IO>(
    incoming: impl Stream<Item = io::Result<IO>> + Send + 'static,
    router: tonic::transport::server::Router,
) -> Result<(), tonic::transport::Error>
where
    IO: AsyncRead + AsyncWrite + tonic::transport::server::Connected + Unpin + Send + 'static,
    IO::ConnectInfo: Clone + Send + Sync + 'static,
{
    router.serve_with_incoming(incoming).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listen_address_is_a_socket_address_or_a_path() {
        assert_eq!(
            "127.0.0.1:50051".parse::<Listen>(),
            Ok(Listen::Tcp("127.0.0.1:50051".parse().unwrap()))
        );
        assert_eq!(
            "unix:/run/ether.sock".parse::<Listen>(),
            Ok(Listen::Unix("/run/ether.sock".into()))
        );
        assert_eq!(
            "/run/ether.sock".parse::<Listen>(),
            Ok(Listen::Unix("/run/ether.sock".into()))
        );
        assert_eq!(
            "ether.sock".parse::<Listen>(),
            Err("'ether.sock' is not host:port or a socket path (a path has a slash in it)".into())
        );
        assert_eq!(
            Listen::Unix("/run/ether.sock".into()).to_string(),
            "unix:/run/ether.sock"
        );
    }
    #[tokio::test]
    async fn binding_port_zero_answers_with_the_port_the_kernel_gave() {
        let bound = bind(&Listen::Tcp("127.0.0.1:0".parse().unwrap()))
            .await
            .expect("a free port binds");
        let Listen::Tcp(at) = bound.at().expect("a bound listener knows where it is") else {
            panic!("a TCP listen binds a TCP address");
        };
        assert_ne!(at.port(), 0, "port 0 is the request, not the answer");
        assert!(
            std::net::TcpStream::connect(at).is_ok(),
            "what it answered is what it is listening on"
        );
    }

    #[tokio::test]
    async fn a_connection_accepted_over_tcp_has_nagle_off() {
        let bound = bind(&Listen::Tcp("127.0.0.1:0".parse().unwrap()))
            .await
            .expect("a free port binds");
        let Listen::Tcp(at) = bound.at().unwrap() else {
            panic!("a TCP listen binds a TCP address");
        };
        let mut incoming = bound.incoming();
        let _first = tokio::net::TcpStream::connect(at).await.unwrap();
        let _second = tokio::net::TcpStream::connect(at).await.unwrap();
        let Some(Ok(Socket {
            connection,
            io: Io::Tcp(accepted),
        })) = incoming.next().await
        else {
            panic!("the connection arrives as a TCP socket");
        };
        assert!(
            accepted.nodelay().unwrap(),
            "a frame or a session's data is small, and latency is its cost"
        );
        assert_eq!(connection, Connection(1), "numbered as accepted");
        let Some(Ok(second)) = incoming.next().await else {
            panic!("the second connection arrives");
        };
        assert_eq!(second.connection, Connection(2));
    }

    #[tokio::test]
    async fn a_bound_socket_is_at_the_path_it_was_given() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.sock");
        let bound = bind(&Listen::Unix(path.clone()))
            .await
            .expect("a socket binds");
        assert_eq!(bound.at().unwrap(), Listen::Unix(path));
    }
}
