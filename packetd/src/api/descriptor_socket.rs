// SPDX-License-Identifier: ISC

use std::io;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::io::AsyncReadExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::time::timeout;
use tracing::{debug, warn};
use urf::handover::MATCHED;
use urf::wire::station::Client;

use super::{Refused, clients, descriptor};

const TO_NAME_A_CLIENT: Duration = Duration::from_secs(10);
const ACCEPT_AGAIN: Duration = Duration::from_millis(100);

#[derive(Debug, thiserror::Error)]
enum Unmatched {
    #[error("it named no client in time")]
    Silent,
    #[error("it cannot be read or written: {0}")]
    Io(#[from] io::Error),
    #[error("it cannot be a client's: {0:?}")]
    Refused(Refused),
}

pub(super) fn serve(listener: UnixListener, clients: clients::Handle) {
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((socket, _)) => drop(tokio::spawn(passes(socket, clients.clone()))),
                Err(why) => {
                    warn!(error = %why, "a descriptor socket was not accepted");
                    tokio::time::sleep(ACCEPT_AGAIN).await;
                }
            }
        }
    });
}

async fn passes(socket: UnixStream, clients: clients::Handle) {
    match matched(socket, &clients).await {
        Ok((socket, matched)) => tokio::select! {
            () = matched.ended() => {}
            () = closed(&socket) => {}
        },
        Err(why) => debug!("a descriptor socket is closed: {why}"),
    }
}

async fn matched(
    mut socket: UnixStream,
    clients: &clients::Handle,
) -> Result<(Arc<UnixStream>, clients::DescriptorSocket), Unmatched> {
    let mut named = [0; descriptor::LENGTH];
    timeout(TO_NAME_A_CLIENT, socket.read_exact(&mut named))
        .await
        .map_err(|_| Unmatched::Silent)??;
    let client = Client::new(Bytes::copy_from_slice(&named))
        .ok_or(Unmatched::Refused(Refused::UnknownDescriptor))?;
    let socket = Arc::new(socket);
    let matched =
        clients.passes_descriptors(&client, Arc::clone(&socket)).map_err(Unmatched::Refused)?;
    socket.writable().await?;
    socket.try_write(&MATCHED)?;
    Ok((socket, matched))
}

async fn closed(socket: &UnixStream) {
    loop {
        if socket.readable().await.is_err() {
            return;
        }
        match socket.try_read(&mut [0; 1]) {
            Err(why) if why.kind() == io::ErrorKind::WouldBlock => {}
            Ok(_) | Err(_) => return,
        }
    }
}
