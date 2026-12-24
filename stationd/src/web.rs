// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::os::fd::AsFd;

use tokio::net::TcpStream;

use crate::supervisor::Passer;
use internet_utils::serve::{self, Binding, Serving};
use internet_utils::web::Scheme;

pub async fn serve(binding: Binding, webd: Passer) -> std::io::Result<Serving> {
    let scheme = if binding.tls.is_some() { Scheme::Https } else { Scheme::Http };
    let bound = serve::bind(binding, "HTTP").await?;
    let local = bound.local;
    let (listener, cancel, _) = bound.into_listener();
    let task = tokio::spawn(async move {
        let name = format!("{scheme} on {local}");
        serve::accept(listener, &name, &cancel, |stream, browser| {
            pass(&webd, scheme, &stream, browser);
            std::future::ready(())
        })
        .await;
    });
    Ok(Serving { local, task })
}

fn pass(webd: &Passer, scheme: Scheme, stream: &TcpStream, browser: SocketAddr) {
    if let Err(e) = webd.pass(scheme.number(), stream.as_fd()) {
        log::warn!("{scheme} from {browser}: closed, because it cannot be passed to webd: {e}");
    }
}

#[cfg(test)]
mod tests;
