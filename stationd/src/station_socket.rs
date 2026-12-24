// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixStream;

use station_api::v1::lookup_server::LookupServer;
use tokio_stream::StreamExt;
use tokio_util::sync::{CancellationToken, DropGuard};
use tonic::transport::Server;
use tonic::transport::server::Router;

use crate::lookup::Directory;

pub fn serve(router: Router, socket: UnixStream, ended: CancellationToken) -> std::io::Result<()> {
    socket.set_nonblocking(true)?;
    let socket = tokio::net::UnixStream::from_std(socket)?;
    let incoming =
        tokio_stream::once(Ok::<_, std::io::Error>(socket)).chain(tokio_stream::pending());
    tokio::spawn(async move {
        if let Err(e) = router.serve_with_incoming_shutdown(incoming, ended.cancelled_owned()).await
        {
            log::debug!("a station socket ended: {e}");
        }
    });
    Ok(())
}

pub fn lookup(directory: &Directory) -> std::io::Result<(UnixStream, DropGuard)> {
    let (ours, theirs) = UnixStream::pair()?;
    let ended = CancellationToken::new();
    let router = Server::builder().add_service(LookupServer::new(directory.clone()));
    serve(router, ours, ended.clone())?;
    Ok((theirs, ended.drop_guard()))
}
