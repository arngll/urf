// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixStream;

use station_api::v1::lookup_server::LookupServer;
use tokio_util::sync::{CancellationToken, DropGuard};
use tonic::transport::Server;

use internet_utils::station_socket::{Directory, serve};

pub fn lookup(directory: &Directory) -> std::io::Result<(UnixStream, DropGuard)> {
    let (ours, theirs) = UnixStream::pair()?;
    let ended = CancellationToken::new();
    let router = Server::builder().add_service(LookupServer::new(directory.clone()));
    serve(router, ours, ended.clone())?;
    Ok((theirs, ended.drop_guard()))
}

#[cfg(test)]
mod tests;
