// SPDX-License-Identifier: ISC

use std::path::Path;
use std::sync::Arc;

use tokio::net::{UnixListener, UnixStream};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::UnixListenerStream;
use tokio_util::sync::CancellationToken;
use urf::packetd::Protocol;
use urf::time::Clock;

use crate::Conferences;
use crate::config::Config;

pub struct Served {
    pub client: chatd_client::conference::Conferences,
    pub conferences: Conferences,
    pub cancel: CancellationToken,
}

pub fn config(directory: &Path, conferences: &str) -> Config {
    let settings = format!(
        "id \"N7LEM\"\npublisher \"{}\"\n{conferences}",
        directory.join("conferences.sock").display()
    );
    Config::parse(&settings.parse().expect("KDL")).expect("a chatd stanza")
}

async fn started(
    config: &Config,
    packetd: Option<&Arc<Protocol>>,
    clock: &Clock,
) -> (Conferences, CancellationToken) {
    let cancel = CancellationToken::new();
    let conferences =
        Conferences::start(config, packetd, clock, &cancel).await.expect("a place to publish");
    (conferences, cancel)
}

pub async fn served(config: &Config, packetd: Option<&Arc<Protocol>>, clock: &Clock) -> Served {
    let (conferences, cancel) = started(config, packetd, clock).await;
    let (ours, theirs) = UnixStream::pair().expect("a socket pair");
    let incoming = tokio_stream::once(Ok::<_, std::io::Error>(ours)).chain(tokio_stream::pending());
    tokio::spawn(crate::router(conferences.clone()).serve_with_incoming(incoming));
    let client = chatd_client::conference::Conferences::over(urf::dial::over(theirs));
    Served { client, conferences, cancel }
}

pub async fn listening(config: &Config, at: &Path) -> Served {
    let (conferences, cancel) = started(config, None, &Clock::system()).await;
    let listener = UnixListener::bind(at).expect("a socket for chatd");
    let incoming = UnixListenerStream::new(listener);
    tokio::spawn(crate::router(conferences.clone()).serve_with_incoming(incoming));
    let client =
        chatd_client::conference::Conferences::at(&urf::dial::Address::Unix(at.to_owned()));
    Served { client, conferences, cancel }
}
