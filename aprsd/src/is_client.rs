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
const SILENCE: Duration = Duration::from_secs(120);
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
            async { unless_silent(connect(&config)).await? }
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

async fn unless_silent<T>(heard: impl Future<Output = T>) -> Result<T, std::io::Error> {
    tokio::time::timeout(SILENCE, heard).await.map_err(|_| {
        let silence = urf::duration::friendly(SILENCE);
        let why = format!("the server has sent nothing for {silence}");
        std::io::Error::new(std::io::ErrorKind::TimedOut, why)
    })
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
    Session { lines, writer }: Session,
    inbound: &mpsc::Sender<Bytes>,
    outbound_rx: &mut mpsc::Receiver<Bytes>,
    cancel: &CancellationToken,
) -> Result<(), std::io::Error> {
    tokio::select! {
        biased;

        _ = cancel.cancelled() => Ok(()),

        // Inbound: server → igate.
        ended = receive(lines, inbound) => ended,

        // Outbound: igate → server.
        ended = send(writer, outbound_rx) => ended,
    }
}

async fn receive(
    mut lines: Split<BufReader<OwnedReadHalf>>,
    inbound: &mpsc::Sender<Bytes>,
) -> Result<(), std::io::Error> {
    while let Some(line) = unless_silent(next_line(&mut lines)).await?? {
        // Skip server comments (lines starting with '#').
        if !line.starts_with(b"#") && !line.is_empty() && inbound.try_send(line).is_err() {
            log::warn!("APRS-IS: channel to the igate full, line dropped");
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::ConnectionReset, "server closed connection"))
}

async fn send(
    mut writer: OwnedWriteHalf,
    outbound_rx: &mut mpsc::Receiver<Bytes>,
) -> Result<(), std::io::Error> {
    while let Some(line) = outbound_rx.recv().await {
        writer.write_all(&line).await?;
        writer.write_all(b"\r\n").await?;
        writer.flush().await?;
    }
    std::future::pending().await
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;
    use tokio::time::Instant;
    use urf::telemetry::testing::{keep_warnings, warnings_about};

    use super::*;

    const LOGGED_IN: &[u8] = b"# aprsc 2.1.14\r\n\
          # logresp N0CALL unverified, server T2TEST\r\n\
          KZ2X>APRS,TCPIP*:>hello\r\n";

    async fn a_server() -> (TcpListener, IsClientConfig) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = IsClientConfig {
            host: "127.0.0.1".to_owned(),
            port: listener.local_addr().unwrap().port(),
            id: "N0CALL".to_owned(),
            passcode: None,
            filter: String::new(),
        };
        (listener, config)
    }

    async fn dialed_again(listener: &TcpListener) -> TcpStream {
        let accepted = tokio::time::timeout(Duration::from_secs(3600), listener.accept()).await;
        accepted.expect("the client dials again").unwrap().0
    }

    #[tokio::test]
    async fn a_line_that_is_not_utf_8_is_passed_on_and_the_next_one_follows_it() {
        let (listener, config) = a_server().await;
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

    #[tokio::test]
    async fn a_server_silent_for_two_minutes_is_logged_and_dialed_again() {
        keep_warnings();
        let (listener, config) = a_server().await;
        let server = format!("127.0.0.1:{}", config.port);
        let (inbound, mut lines) = mpsc::channel(2);
        let (_outbound, outbound_rx) = mpsc::channel(1);
        spawn_is_client(config, inbound, outbound_rx, CancellationToken::new());
        let (mut silent, _) = listener.accept().await.unwrap();
        let start = Instant::now();
        silent.write_all(LOGGED_IN).await.unwrap();
        lines.recv().await.unwrap();
        tokio::time::pause();
        let _again = dialed_again(&listener).await;
        let took = start.elapsed().as_secs();
        assert!((125..=130).contains(&took), "two minutes, then the first wait to redial: {took}");
        assert_eq!(
            warnings_about(&server),
            [format!("APRS-IS: connection to {server} ended: the server has sent nothing for 2m")]
        );
    }

    #[tokio::test]
    async fn what_the_station_sends_does_not_hide_that_the_server_is_silent() {
        let (listener, config) = a_server().await;
        let (inbound, mut lines) = mpsc::channel(2);
        let (outbound, outbound_rx) = mpsc::channel(1);
        spawn_is_client(config, inbound, outbound_rx, CancellationToken::new());
        let (mut silent, _) = listener.accept().await.unwrap();
        let start = Instant::now();
        silent.write_all(LOGGED_IN).await.unwrap();
        lines.recv().await.unwrap();
        tokio::time::pause();
        tokio::spawn(async move {
            while outbound.send(Bytes::from_static(b"N0CALL>APBPQR:>73")).await.is_ok() {
                tokio::time::sleep(Duration::from_secs(50)).await;
            }
        });
        let _again = dialed_again(&listener).await;
        let took = start.elapsed().as_secs();
        assert!((125..=130).contains(&took), "two minutes, then the first wait to redial: {took}");
    }

    #[tokio::test]
    async fn a_server_that_sends_only_its_comments_is_kept() {
        let (listener, config) = a_server().await;
        let (inbound, mut lines) = mpsc::channel(2);
        let (_outbound, outbound_rx) = mpsc::channel(1);
        spawn_is_client(config, inbound, outbound_rx, CancellationToken::new());
        let (mut server, _) = listener.accept().await.unwrap();
        server.write_all(LOGGED_IN).await.unwrap();
        lines.recv().await.unwrap();
        tokio::time::pause();
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_secs(20)).await;
            server.write_all(b"# aprsc 2.1.14\r\n").await.unwrap();
        }
        server.write_all(b"W1AW>APRS,TCPIP*:>still here\r\n").await.unwrap();
        assert_eq!(lines.recv().await.as_deref(), Some(&b"W1AW>APRS,TCPIP*:>still here"[..]));
    }

    #[tokio::test]
    async fn a_server_that_does_not_answer_the_login_within_two_minutes_is_dialed_again() {
        keep_warnings();
        let (listener, config) = a_server().await;
        let server = format!("127.0.0.1:{}", config.port);
        let (inbound, _lines) = mpsc::channel(2);
        let (_outbound, outbound_rx) = mpsc::channel(1);
        let start = Instant::now();
        spawn_is_client(config, inbound, outbound_rx, CancellationToken::new());
        let (_silent, _) = listener.accept().await.unwrap();
        tokio::time::pause();
        let _again = dialed_again(&listener).await;
        let took = start.elapsed().as_secs();
        assert!((125..=130).contains(&took), "two minutes, then the first wait to redial: {took}");
        assert_eq!(
            warnings_about(&server),
            [format!("APRS-IS: connection to {server} failed: the server has sent nothing for 2m")]
        );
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
