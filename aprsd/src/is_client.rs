// SPDX-License-Identifier: ISC

//! APRS-IS TCP client.  Connects to an APRS-IS tier 2 server and carries
//! TNC2-format lines between the server and the local APRS igate task,
//! over one channel for each direction.
//!
//! The client reconnects with exponential backoff on disconnect.

use std::time::Duration;

use bytes::Bytes;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Split};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use aprsd::config::Passcode;

/// Build the APRS-IS login string.
///
/// Format: `user CALL pass PASSCODE vers aprsd VERSION filter FILTER`
///
/// If `passcode` is `None`, "-1" is sent, which asks for receive-only mode.
pub fn build_login_string(
    call: &str,
    passcode: Option<Passcode>,
    filter: &str,
    version: &str,
) -> String {
    let pass_str = match passcode {
        Some(pc) => pc.to_string(),
        None => "-1".to_string(),
    };
    let mut login = format!("user {call} pass {pass_str} vers aprsd {version}");
    if !filter.is_empty() {
        login.push_str(&format!(" filter {filter}"));
    }
    login
}

/// Configuration for the APRS-IS client.
pub struct IsClientConfig {
    /// APRS-IS server hostname.
    pub host: String,
    /// APRS-IS server port.
    pub port: u16,
    /// Station ID.
    pub id: String,
    /// APRS-IS passcode (`None` = receive-only).
    pub passcode: Option<Passcode>,
    /// Server-side filter string.
    pub filter: String,
}

/// Spawn the APRS-IS client task.
///
/// Lines received from the server are sent to `inbound`.  Lines read from
/// `outbound_rx` are sent to the server.
pub fn spawn_is_client(
    config: IsClientConfig,
    inbound: mpsc::Sender<Bytes>,
    outbound_rx: mpsc::Receiver<Bytes>,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(run_is_client(config, inbound, outbound_rx, cancel))
}

const INITIAL_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(300);
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Returns the wait between connection attempts, which doubles from
/// [`INITIAL_BACKOFF`] to [`MAX_BACKOFF`] with random jitter added.  A
/// successful connection resets it.
fn reconnecting() -> urf::retry::Backoff {
    urf::retry::Backoff::spread(INITIAL_BACKOFF, MAX_BACKOFF)
}

async fn run_is_client(
    config: IsClientConfig,
    inbound: mpsc::Sender<Bytes>,
    mut outbound_rx: mpsc::Receiver<Bytes>,
    cancel: CancellationToken,
) {
    let addr = format!("{}:{}", config.host, config.port);
    let what = format!("APRS-IS: connection to {addr} failed");
    let mut redial = urf::retry::Redial::new(reconnecting(), &cancel, &what);
    while let Some(session) = redial
        .connected(|| {
            log::info!("APRS-IS: connecting to {addr}");
            connect(&config)
        })
        .await
    {
        if let Err(e) = relay(session, &inbound, &mut outbound_rx, &cancel).await {
            log::warn!("APRS-IS: connection to {addr} ended: {e}");
        }
    }

    log::info!("APRS-IS: client shut down");
}

/// A connection to the server, logged in.
struct Session {
    lines: Split<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

async fn next_line(
    lines: &mut Split<BufReader<OwnedReadHalf>>,
) -> Result<Option<Bytes>, std::io::Error> {
    let line = lines.next_segment().await?;
    Ok(line.map(|mut line| {
        while line.last() == Some(&b'\r') {
            line.pop();
        }
        line.into()
    }))
}

/// Connect to the APRS-IS server and authenticate.
async fn connect(config: &IsClientConfig) -> Result<Session, std::io::Error> {
    let addr = format!("{}:{}", config.host, config.port);
    let stream = TcpStream::connect(&addr).await?;
    stream.set_nodelay(true)?;

    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).split(b'\n');

    // Read server banner.
    if let Some(banner) = next_line(&mut lines).await? {
        log::info!("APRS-IS: {}", String::from_utf8_lossy(&banner));
    }

    // Send login.
    let login = build_login_string(&config.id, config.passcode, &config.filter, VERSION);
    writer.write_all(login.as_bytes()).await?;
    writer.write_all(b"\r\n").await?;
    writer.flush().await?;
    log::info!("APRS-IS: sent login for {}", config.id);

    // Read login response.
    if let Some(response) = next_line(&mut lines).await? {
        let response = String::from_utf8_lossy(&response);
        if response.contains("unverified") && config.passcode.is_some() {
            log::warn!("APRS-IS: login unverified (bad passcode?)");
        } else {
            log::info!("APRS-IS: {response}");
        }
    }

    Ok(Session { lines, writer })
}

/// Run the bidirectional line relay until disconnect or cancellation.
async fn relay(
    Session { mut lines, mut writer }: Session,
    inbound: &mpsc::Sender<Bytes>,
    outbound_rx: &mut mpsc::Receiver<Bytes>,
    cancel: &CancellationToken,
) -> Result<(), std::io::Error> {
    loop {
        tokio::select! {
            biased;

            _ = cancel.cancelled() => return Ok(()),

            // Inbound: server → igate.
            line = next_line(&mut lines) => {
                match line {
                    Ok(Some(line)) => {
                        // Skip server comments (lines starting with '#').
                        if !line.starts_with(b"#")
                            && !line.is_empty()
                            && inbound.try_send(line).is_err()
                        {
                            log::warn!("APRS-IS: channel to the igate full, line dropped");
                        }
                    }
                    Ok(None) => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionReset,
                            "server closed connection",
                        ));
                    }
                    Err(e) => return Err(e),
                }
            }

            // Outbound: igate → server.
            Some(line) = outbound_rx.recv() => {
                writer.write_all(&line).await?;
                writer.write_all(b"\r\n").await?;
                writer.flush().await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_line_that_is_not_utf_8_is_passed_on_and_the_next_one_follows_it() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = IsClientConfig {
            host: "127.0.0.1".to_owned(),
            port: listener.local_addr().unwrap().port(),
            id: "N0CALL".to_owned(),
            passcode: None,
            filter: String::new(),
        };
        let (inbound, mut lines) = mpsc::channel(2);
        let (_outbound, outbound_rx) = mpsc::channel(1);
        spawn_is_client(config, inbound, outbound_rx, CancellationToken::new());
        let (mut server, _) = listener.accept().await.unwrap();
        server
            .write_all(
                b"# aprsc 2.1.14\r\n\
                  # logresp N0CALL unverified, server T2TEST\r\n\
                  W1AW>APRS,TCPIP*:>caf\xE9\r\n\
                  KZ2X>APRS,TCPIP*:>hello\r\n",
            )
            .await
            .unwrap();
        assert_eq!(lines.recv().await.as_deref(), Some(&b"W1AW>APRS,TCPIP*:>caf\xE9"[..]));
        assert_eq!(lines.recv().await.as_deref(), Some(&b"KZ2X>APRS,TCPIP*:>hello"[..]));
    }

    #[test]
    fn the_login_names_the_passcode_or_minus_one_and_the_filter() {
        let w1aw = aprsd::config::compute_passcode("W1AW");
        assert_eq!(
            build_login_string("W1AW", Some(w1aw), "r/42/-72/100", "0.1"),
            "user W1AW pass 25988 vers aprsd 0.1 filter r/42/-72/100"
        );
        assert_eq!(build_login_string("W1AW", None, "", "0.1"), "user W1AW pass -1 vers aprsd 0.1");
    }
}
