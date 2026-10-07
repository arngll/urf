// SPDX-License-Identifier: ISC

//! Dialling a tonic service: `http://host:port`, or `unix:/path` for
//! a socket on this host.

use std::path::PathBuf;

use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;
use tonic::transport::{Channel, Endpoint, Error, Uri};

fn connector(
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

pub fn unix_endpoint() -> Endpoint {
    // The URI names nothing the connector uses; HTTP/2 wants an
    // authority all the same.
    Endpoint::from_static("http://unix.socket")
}

/// A channel over the Unix socket at `path`.
pub async fn unix(path: PathBuf) -> Result<Channel, Error> {
    unix_endpoint().connect_with_connector(connector(path)).await
}

pub fn unix_lazy(endpoint: Endpoint, path: PathBuf) -> Channel {
    endpoint.connect_with_connector_lazy(connector(path))
}

/// A channel to the service at `target`.
pub async fn dial(target: &str) -> Result<Channel, Error> {
    match target.strip_prefix("unix:") {
        Some(path) => unix(PathBuf::from(path)).await,
        None => Endpoint::from_shared(target.to_owned())?.connect().await,
    }
}

pub fn dial_lazy(target: &str) -> Result<Channel, Error> {
    Ok(match target.strip_prefix("unix:") {
        Some(path) => unix_lazy(unix_endpoint(), PathBuf::from(path)),
        None => Endpoint::from_shared(target.to_owned())?.connect_lazy(),
    })
}
