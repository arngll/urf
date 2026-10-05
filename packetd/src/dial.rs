// SPDX-License-Identifier: ISC

//! Dialling a tonic service: `http://host:port`, or `unix:/path` for
//! a socket on this host.  The `call` binary and the tests reach the
//! session interface this way; the modem adapter reaches a modem
//! over its Unix socket with [`unix`].

use std::path::PathBuf;

use tonic::transport::{Channel, Endpoint, Error, Uri};

/// A channel over the Unix socket at `path`.
pub async fn unix(path: PathBuf) -> Result<Channel, Error> {
    // The URI names nothing the connector uses; HTTP/2 wants an
    // authority all the same.
    Endpoint::from_static("http://unix.socket")
        .connect_with_connector(tower::service_fn(move |_: Uri| {
            let path = path.clone();
            async move {
                tokio::net::UnixStream::connect(path)
                    .await
                    .map(hyper_util::rt::TokioIo::new)
            }
        }))
        .await
}

/// A channel to the service at `target`.
pub async fn dial(target: &str) -> Result<Channel, Error> {
    match target.strip_prefix("unix:") {
        Some(path) => unix(PathBuf::from(path)).await,
        None => Endpoint::from_shared(target.to_owned())?.connect().await,
    }
}
