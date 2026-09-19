// SPDX-License-Identifier: MIT

//! Where a service is served: a TCP address, or a Unix domain socket
//! for a client on the same host.  The modem binaries listen for ukza
//! this way, and ukza serves the session interface this way; the
//! binaries have no crate of their own to share it through.

use std::net::SocketAddr;
use std::path::PathBuf;

/// A `--listen` argument: `host:port`, or a socket path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listen {
    Tcp(SocketAddr),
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
#[allow(dead_code)]
pub enum Bound {
    Tcp(tokio::net::TcpListener),
    Unix(tokio::net::UnixListener, PathBuf),
}

impl Bound {
    /// Where it is listening, as a client must reach it.
    #[allow(dead_code)]
    pub fn at(&self) -> std::io::Result<Listen> {
        match self {
            Self::Tcp(listener) => listener.local_addr().map(Listen::Tcp),
            Self::Unix(_, path) => Ok(Listen::Unix(path.clone())),
        }
    }
}

/// Bind where `listen` says, without serving anything yet.
#[allow(dead_code)]
pub async fn bind(listen: &Listen) -> std::io::Result<Bound> {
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

/// Serve `router` on an already-bound listener.
#[allow(dead_code)]
pub async fn serve(
    bound: Bound,
    router: tonic::transport::server::Router,
) -> Result<(), Box<dyn std::error::Error>> {
    match bound {
        Bound::Tcp(listener) => {
            // Nagle off, as `Server::builder().serve()` would have:
            // a modem's frames are small and latency is their cost.
            let incoming =
                tonic::transport::server::TcpIncoming::from_listener(listener, true, None)
                    .map_err(|e| format!("cannot serve on the bound listener: {e}"))?;
            Ok(router.serve_with_incoming(incoming).await?)
        }
        Bound::Unix(listener, _) => {
            let incoming = tokio_stream::wrappers::UnixListenerStream::new(listener);
            Ok(router.serve_with_incoming(incoming).await?)
        }
    }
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
    async fn a_bound_socket_is_at_the_path_it_was_given() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.sock");
        let bound = bind(&Listen::Unix(path.clone()))
            .await
            .expect("a socket binds");
        assert_eq!(bound.at().unwrap(), Listen::Unix(path));
    }
}
