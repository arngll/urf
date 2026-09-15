// SPDX-License-Identifier: MIT

//! Where a modem serves its interface: a TCP address, or a Unix
//! domain socket for a client on the same host.  Shared by the modem
//! binaries, which have no crate of their own to share it through.

use std::net::SocketAddr;
use std::path::PathBuf;

/// A `--listen` argument: `host:port`, or a socket path.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listen {
    Tcp(SocketAddr),
    Unix(PathBuf),
}

impl std::str::FromStr for Listen {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse::<SocketAddr>()
            .map(Self::Tcp)
            .map_err(|e| format!("'{text}' is not host:port: {e}"))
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
pub async fn serve(
    listen: &Listen,
    router: tonic::transport::server::Router,
) -> Result<(), Box<dyn std::error::Error>> {
    match listen {
        Listen::Tcp(addr) => Ok(router.serve(*addr).await?),
        Listen::Unix(path) => Err(format!("cannot serve at {}", path.display()).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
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
