// SPDX-License-Identifier: MIT

//! APRS-IS TCP client — connects to an APRS-IS tier 2 server and
//! bridges TNC2-format lines between the server and the local APRS
//! engine task.
//!
//! Outbound lines from the engine arrive on a channel; inbound lines
//! from the server are forwarded to the engine via its handle.
//! The client reconnects with exponential backoff on disconnect.

use std::time::Duration;

use backoff::backoff::Backoff;
use backoff::{ExponentialBackoff, ExponentialBackoffBuilder};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::aprs::config::Passcode;
use crate::core::services::aprs::AprsHandle;

/// Build the APRS-IS login string.
///
/// Format: `user CALL pass PASSCODE vers noded 0.1 filter FILTER`
/// `None` passcode sends "-1" for receive-only mode.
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
    let mut login = format!("user {call} pass {pass_str} vers noded {version}");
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
/// `outbound_rx` receives TNC2 lines from the APRS engine for transmission
/// to the APRS-IS server.  The caller should create the channel and pass the
/// sender to the APRS task as `aprs_is_tx`.
pub fn spawn_is_client(
    config: IsClientConfig,
    aprs_handle: AprsHandle,
    outbound_rx: mpsc::Receiver<String>,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(run_is_client(config, aprs_handle, outbound_rx, cancel))
}

const INITIAL_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(300);
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The wait between connection attempts: doubling from
/// [`INITIAL_BACKOFF`] to [`MAX_BACKOFF`], reset by a connection that
/// logs in.
fn reconnecting() -> ExponentialBackoff {
    ExponentialBackoffBuilder::new()
        .with_initial_interval(INITIAL_BACKOFF)
        .with_max_interval(MAX_BACKOFF)
        .with_max_elapsed_time(None)
        .build()
}

async fn run_is_client(
    config: IsClientConfig,
    aprs_handle: AprsHandle,
    mut outbound_rx: mpsc::Receiver<String>,
    cancel: CancellationToken,
) {
    let mut backoff = reconnecting();

    loop {
        if cancel.is_cancelled() {
            break;
        }

        let addr = format!("{}:{}", config.host, config.port);
        log::info!("APRS-IS: connecting to {addr}");

        let session = match connect(&config).await {
            Ok(session) => {
                backoff.reset();
                session
            }
            Err(e) => {
                log::warn!("APRS-IS: connection to {addr} failed: {e}");
                let wait = backoff.next_backoff().unwrap_or(MAX_BACKOFF);
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = cancel.cancelled() => break,
                }
                continue;
            }
        };

        match relay(session, &aprs_handle, &mut outbound_rx, &cancel).await {
            Ok(()) => {
                // Clean shutdown (cancellation).
                break;
            }
            Err(e) => {
                log::warn!("APRS-IS: connection to {addr} ended: {e}");
                tokio::select! {
                    _ = tokio::time::sleep(INITIAL_BACKOFF) => {}
                    _ = cancel.cancelled() => break,
                }
            }
        }
    }

    log::info!("APRS-IS: client shut down");
}

/// A connection to the server, logged in.
struct Session {
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

/// Connect to the APRS-IS server and authenticate.
async fn connect(config: &IsClientConfig) -> Result<Session, std::io::Error> {
    let addr = format!("{}:{}", config.host, config.port);
    let stream = TcpStream::connect(&addr).await?;
    stream.set_nodelay(true)?;

    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();

    // Read server banner.
    if let Some(banner) = lines.next_line().await? {
        log::info!("APRS-IS: {banner}");
    }

    // Send login.
    let login = build_login_string(&config.id, config.passcode, &config.filter, VERSION);
    writer.write_all(login.as_bytes()).await?;
    writer.write_all(b"\r\n").await?;
    writer.flush().await?;
    log::info!("APRS-IS: sent login for {}", config.id);

    // Read login response.
    if let Some(response) = lines.next_line().await? {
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
    aprs_handle: &AprsHandle,
    outbound_rx: &mut mpsc::Receiver<String>,
    cancel: &CancellationToken,
) -> Result<(), std::io::Error> {
    loop {
        tokio::select! {
            biased;

            _ = cancel.cancelled() => return Ok(()),

            // Inbound: server → engine.
            line = lines.next_line() => {
                match line {
                    Ok(Some(line)) => {
                        // Skip server comments (lines starting with '#').
                        if !line.starts_with('#') && !line.is_empty() {
                            aprs_handle.send_is_line(line);
                        }
                    }
                    Ok(None) => {
                        // EOF — server closed connection.
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionReset,
                            "server closed connection",
                        ));
                    }
                    Err(e) => return Err(e),
                }
            }

            // Outbound: engine → server.
            Some(line) = outbound_rx.recv() => {
                writer.write_all(line.as_bytes()).await?;
                writer.write_all(b"\r\n").await?;
                writer.flush().await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_names_the_passcode_or_minus_one_and_the_filter() {
        let w1aw = crate::aprs::config::compute_passcode("W1AW");
        assert_eq!(
            build_login_string("W1AW", Some(w1aw), "r/42/-72/100", "0.1"),
            "user W1AW pass 25988 vers noded 0.1 filter r/42/-72/100"
        );
        assert_eq!(build_login_string("W1AW", None, "", "0.1"), "user W1AW pass -1 vers noded 0.1");
    }
}
