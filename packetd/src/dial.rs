// SPDX-License-Identifier: MIT

//! Dialling the session interface: `http://host:port`, or
//! `unix:/path` for a socket on this host.  Shared by the `call`
//! binary and the tests, which have no crate to share it through.

/// A channel to the session interface at `target`.
pub async fn dial(target: &str) -> Result<tonic::transport::Channel, tonic::transport::Error> {
    match target.strip_prefix("unix:") {
        Some(path) => {
            // The URI names nothing the connector uses; HTTP/2 wants
            // an authority all the same.
            let path = std::path::PathBuf::from(path);
            tonic::transport::Endpoint::from_static("http://unix.socket")
                .connect_with_connector(tower::service_fn(move |_: tonic::transport::Uri| {
                    let path = path.clone();
                    async move {
                        tokio::net::UnixStream::connect(path)
                            .await
                            .map(hyper_util::rt::TokioIo::new)
                    }
                }))
                .await
        }
        None => {
            tonic::transport::Endpoint::from_shared(target.to_owned())?
                .connect()
                .await
        }
    }
}
