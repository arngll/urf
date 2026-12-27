// SPDX-License-Identifier: ISC

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use urf::tcp::end_if_gone_or_unread;

use super::PEER_LIMITS;
use super::config::Caller;
use super::peer::{Host, NameLookup};

const ACCEPT_AGAIN: Duration = Duration::from_secs(1);

pub(crate) struct Expected {
    pub(crate) caller: Caller,
    pub(crate) connections: mpsc::Sender<TcpStream>,
}

pub(crate) async fn accept(
    listener: TcpListener,
    expected: Arc<[Expected]>,
    names: Arc<dyn NameLookup>,
) {
    loop {
        let (stream, from) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                tracing::warn!(error = %e, "cannot accept a connection");
                tokio::time::sleep(ACCEPT_AGAIN).await;
                continue;
            }
        };
        let Some(one) = expecting(from.ip(), &expected, &*names).await else {
            tracing::debug!(%from, "a connection from nobody peered");
            continue;
        };
        if let Err(e) = end_if_gone_or_unread(&stream, PEER_LIMITS) {
            tracing::warn!(%from, error = %e, "cannot set the limits of a connection");
            continue;
        }
        if one.connections.send(stream).await.is_err() {
            tracing::debug!(%from, "the channel of this peer has ended");
        }
    }
}

async fn expecting<'a>(
    from: IpAddr,
    expected: &'a [Expected],
    names: &dyn NameLookup,
) -> Option<&'a Expected> {
    let by_address = Caller::At(Host::Ip(from));
    if let Some(one) = expected.iter().find(|one| one.caller == by_address) {
        return Some(one);
    }
    for one in expected {
        let Caller::At(Host::Name(name)) = &one.caller else { continue };
        match names.look_up(name).await {
            Ok(addresses) if addresses.contains(&from) => return Some(one),
            Ok(_) => {}
            Err(e) => tracing::debug!(%name, error = %e, "cannot find a caller's address"),
        }
    }
    expected.iter().find(|one| one.caller == Caller::Anyone)
}
