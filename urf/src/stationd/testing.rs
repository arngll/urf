// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixStream;

use tonic::transport::server::Router;

use super::Socket;

pub mod heard;
pub mod serving;
pub mod stationd;

pub async fn serve_station(router: Router, socket: UnixStream) {
    socket.set_nonblocking(true).expect("a nonblocking socket");
    let socket = tokio::net::UnixStream::from_std(socket).expect("a tokio socket");
    let _ = router
        .serve_with_incoming(tokio_stream::StreamExt::chain(
            tokio_stream::once(Ok::<_, std::io::Error>(socket)),
            tokio_stream::pending(),
        ))
        .await;
}

pub async fn station_socket(router: Router) -> Socket {
    let (ours, theirs) = UnixStream::pair().expect("a socket pair");
    tokio::spawn(serve_station(router, ours));
    Socket::over(theirs.into()).await.expect("the station socket")
}
