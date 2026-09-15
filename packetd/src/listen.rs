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

/// Serve `router` where `listen` says.
#[allow(dead_code)]
pub async fn serve(
    listen: &Listen,
    router: tonic::transport::server::Router,
) -> Result<(), Box<dyn std::error::Error>> {
    match listen {
        Listen::Tcp(addr) => Ok(router.serve(*addr).await?),
        Listen::Unix(path) => {
            if path.exists() {
                std::fs::remove_file(path)?;
            }
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            let listener = tokio::net::UnixListener::bind(path)?;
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
}
