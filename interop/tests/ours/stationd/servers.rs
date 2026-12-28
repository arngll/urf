// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use testkit::{ChildGuard, write_file};

use interop::stationd as support;

const WITHIN: Duration = Duration::from_secs(20);

struct Ports {
    smtp: u16,
    pop3: u16,
    imap: u16,
    nntp: u16,
    ftp: u16,
    finger: u16,
    relay: u16,
    ssh: u16,
    http: u16,
}

fn config(data: &Path) -> String {
    format!(
        r#"station {{
    id "N7LEM"
    storage "{}"
    sockets "{}"
}}
services {{
    ssh {{ address tcp "127.0.0.1" 0 }}
    http {{ address tcp "127.0.0.1" 0 }}
    finger {{ address tcp "127.0.0.1" 0 }}
    relay {{ address tcp "127.0.0.1" 0 }}
    bbs {{
        smtp {{ address tcp "127.0.0.1" 0 }}
        pop3 {{ address tcp "127.0.0.1" 0 }}
        imap {{ address tcp "127.0.0.1" 0 }}
        nntp {{ address tcp "127.0.0.1" 0 }}
        ftp {{ address tcp "127.0.0.1" 0 }}
    }}
}}
"#,
        data.display(),
        data.with_file_name("sockets").display()
    )
}

fn stationd(dir: &Path) -> (ChildGuard, Ports) {
    let data = dir.join("data");
    support::add_sysop(&data, "N7LEM", "s3cret");
    let mut child = support::stationd_up(dir, &config(&data), &[]);
    let mut port = |service: &str| child.bound(service, WITHIN).port();
    let ports = Ports {
        smtp: port("smtp"),
        pop3: port("pop3"),
        imap: port("imap"),
        nntp: port("nntp"),
        ftp: port("ftp"),
        finger: port("finger"),
        relay: port("relay"),
        ssh: port("ssh"),
        http: port("http"),
    };
    (child, ports)
}

fn heard(port: u16, say: &[u8], until: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(say).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    let deadline = Instant::now() + WITHIN;
    let mut heard = Vec::new();
    let mut chunk = [0; 512];
    while !String::from_utf8_lossy(&heard).contains(until) {
        assert!(Instant::now() < deadline, "no {until:?} in {:?}", String::from_utf8_lossy(&heard));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => heard.extend_from_slice(&chunk[..n]),
            Err(_) => {}
        }
    }
    String::from_utf8_lossy(&heard).into_owned()
}

struct Trusting;

impl russh::client::Handler for Trusting {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

async fn sftp_listing(port: u16) -> Vec<String> {
    let config = Arc::new(russh::client::Config::default());
    let mut caller = russh::client::connect(config, ("127.0.0.1", port), Trusting).await.unwrap();
    assert!(caller.authenticate_password("N7LEM", "s3cret").await.unwrap().success());
    let channel = caller.channel_open_session().await.unwrap();
    channel.request_subsystem(true, "sftp").await.unwrap();
    let sftp = russh_sftp::client::SftpSession::new(channel.into_stream()).await.unwrap();
    let mut names: Vec<String> =
        sftp.read_dir("/").await.unwrap().map(|entry| entry.file_name()).collect();
    names.sort();
    names
}

#[test]
fn stationd_answers_each_internet_protocol_it_is_configured_for() {
    let dir = tempfile::tempdir().unwrap();
    let (_stationd, ports) = stationd(dir.path());

    assert_eq!(heard(ports.smtp, b"", "\r\n"), "220 N7LEM ubb SMTP Service Ready\r\n");
    assert_eq!(heard(ports.pop3, b"", "\r\n"), "+OK N7LEM ubb POP3 server ready\r\n");
    assert_eq!(heard(ports.nntp, b"", "\r\n"), "200 N7LEM ubb NNTP server ready (posting ok)\r\n");
    assert_eq!(heard(ports.imap, b"", "\r\n"), "* OK N7LEM IMAP4rev1 ready\r\n");
    assert_eq!(heard(ports.ftp, b"", "\r\n"), "220 ubb BBS FTP server ready\r\n");
    assert_eq!(
        heard(ports.finger, b"\r\n", "(none)\r\n"),
        "Online users at N7LEM:\r\n  (none)\r\n"
    );
    assert_eq!(heard(ports.relay, b"W1AW\r\n", "\r\n"), "Password :\r\n");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    assert_eq!(runtime.block_on(sftp_listing(ports.ssh)), ["N7LEM"]);
    let page = heard(
        ports.http,
        b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        "</html>",
    );
    assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
    assert!(
        page.contains(
            "<h1>N7LEM</h1><p>webd 0.1.0</p><table><tr><td>Sessions</td><td>0</td></tr>\
             <tr><td>packetd</td><td>not attached</td></tr></table>"
        ),
        "{page}"
    );
}

#[test]
fn the_web_terminal_reaches_the_node_prompt_in_a_process_of_its_own() {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let dir = tempfile::tempdir().unwrap();
    let (_stationd, ports) = stationd(dir.path());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let heard = runtime.block_on(async {
        let mut request =
            format!("ws://127.0.0.1:{}/terminal/ws", ports.http).into_client_request().unwrap();
        request.headers_mut().insert("authorization", "Basic TjdMRU06czNjcmV0".parse().unwrap());
        let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        let mut heard = String::new();
        while !heard.contains("N7LEM > ") {
            match tokio::time::timeout(WITHIN, socket.next()).await {
                Ok(Some(Ok(message))) => heard.push_str(&message.into_text().unwrap()),
                other => panic!("no prompt: {other:?} after {heard:?}"),
            }
        }
        heard
    });
    assert!(heard.ends_with("N7LEM > "), "{heard}");
}

#[test]
fn a_web_terminal_session_is_listed_from_the_address_the_browser_came_from() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let dir = tempfile::tempdir().unwrap();
    let (_stationd, ports) = stationd(dir.path());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (heard, browser) = runtime.block_on(async {
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", ports.http)).await.unwrap();
        let browser = stream.local_addr().unwrap();
        let mut request =
            format!("ws://127.0.0.1:{}/terminal/ws", ports.http).into_client_request().unwrap();
        request.headers_mut().insert("authorization", "Basic TjdMRU06czNjcmV0".parse().unwrap());
        let (mut socket, _) = tokio_tungstenite::client_async(request, stream).await.unwrap();
        let mut heard = String::new();
        let mut asked = false;
        while !heard.contains("Sessions: 1") || !heard.ends_with("N7LEM > ") {
            if !asked && heard.ends_with("N7LEM > ") {
                socket.send(Message::Text("USERS".into())).await.unwrap();
                asked = true;
            }
            match tokio::time::timeout(WITHIN, socket.next()).await {
                Ok(Some(Ok(message))) => heard.push_str(&message.into_text().unwrap()),
                other => panic!("no USERS: {other:?} after {heard:?}"),
            }
        }
        (heard, browser)
    });
    assert!(heard.contains(&format!("\n  N7LEM (HTTP {browser})")), "{heard}");
}

#[derive(Debug, PartialEq)]
enum Ended {
    Eof,
    Close,
}

async fn ssh_shell(port: u16) -> (String, Vec<Ended>) {
    let config = Arc::new(russh::client::Config::default());
    let mut caller = russh::client::connect(config, ("127.0.0.1", port), Trusting).await.unwrap();
    assert!(caller.authenticate_password("N7LEM", "s3cret").await.unwrap().success());
    let mut channel = caller.channel_open_session().await.unwrap();
    channel.request_shell(true).await.unwrap();
    let mut heard = String::new();
    while !heard.ends_with("N7LEM > ") {
        match tokio::time::timeout(WITHIN, channel.wait()).await {
            Ok(Some(russh::ChannelMsg::Data { data })) => {
                heard.push_str(&String::from_utf8_lossy(&data));
            }
            Ok(Some(_)) => {}
            other => panic!("no prompt: {other:?} after {heard:?}"),
        }
    }
    channel.data(&b"B\r"[..]).await.unwrap();
    let mut ended = Vec::new();
    while ended.last() != Some(&Ended::Close) {
        match tokio::time::timeout(WITHIN, channel.wait()).await {
            Ok(Some(russh::ChannelMsg::Eof)) => ended.push(Ended::Eof),
            Ok(Some(russh::ChannelMsg::Close)) | Ok(None) => ended.push(Ended::Close),
            Ok(Some(_)) => {}
            Err(elapsed) => panic!("not closed: {elapsed:?} after {ended:?}"),
        }
    }
    (heard, ended)
}

#[test]
fn an_ssh_shell_reaches_the_node_prompt_and_ends_with_end_of_file_then_close_on_bye() {
    let dir = tempfile::tempdir().unwrap();
    let (_stationd, ports) = stationd(dir.path());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (heard, ended) = runtime.block_on(ssh_shell(ports.ssh));
    assert!(heard.ends_with("N7LEM > "), "{heard}");
    assert_eq!(ended, [Ended::Eof, Ended::Close]);
}

async fn certificate(port: u16) -> Vec<u8> {
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let name = rustls_pki_types::ServerName::try_from("localhost").unwrap();
    let secured =
        internet_utils::tls::testing::trust_anything().connect(name, stream).await.unwrap();
    let (_, session) = secured.get_ref();
    session.peer_certificates().unwrap()[0].to_vec()
}

#[test]
fn every_binding_that_presents_the_station_certificate_presents_the_same_one() {
    let dir = tempfile::tempdir().unwrap();
    let config = support::in_memory(dir.path())
        + r#"tls {
    auto_cert #true
}
services {
    telnet { address tcp "127.0.0.1" 0 { tls {} } }
    finger { address tcp "127.0.0.1" 0 { tls {} } }
    http { address tcp "127.0.0.1" 0 { tls {} } }
    bbs {
        smtp { address tcp "127.0.0.1" 0 { tls {} } }
    }
}
"#;
    let config = write_file(dir.path(), "stationd.kdl", &config);
    let mut child = support::spawn_stationd(&config, &[], &[]);
    let telnet = child.bound("telnet", WITHIN).port();
    let smtp = child.bound("smtp", WITHIN).port();
    let finger = child.bound("finger", WITHIN).port();
    let http = child.bound("http", WITHIN).port();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (telnet, smtp, finger, http) = runtime.block_on(async {
        (
            certificate(telnet).await,
            certificate(smtp).await,
            certificate(finger).await,
            certificate(http).await,
        )
    });
    assert!(!telnet.is_empty());
    assert_eq!(telnet, smtp);
    assert_eq!(telnet, finger);
    assert_eq!(telnet, http);
}

struct Ftp<S> {
    stream: tokio::io::BufReader<S>,
}

impl<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin> Ftp<S> {
    async fn reply(&mut self) -> String {
        use tokio::io::AsyncBufReadExt;
        let mut line = String::new();
        tokio::time::timeout(WITHIN, self.stream.read_line(&mut line)).await.unwrap().unwrap();
        line.trim_end().to_owned()
    }

    async fn asks(&mut self, command: &str) -> String {
        use tokio::io::AsyncWriteExt;
        self.stream.write_all(format!("{command}\r\n").as_bytes()).await.unwrap();
        self.stream.flush().await.unwrap();
        self.reply().await
    }
}

fn passive_port(reply: &str) -> u16 {
    let (_, rest) = reply.split_once('(').unwrap_or_else(|| panic!("no address in {reply:?}"));
    let address = rest.split_once(')').unwrap().0;
    if let Some(extended) = address.strip_prefix("|||") {
        return extended.trim_end_matches('|').parse().unwrap();
    }
    let numbers: Vec<u16> = address.split(',').map(|number| number.parse().unwrap()).collect();
    numbers[4] * 256 + numbers[5]
}

fn ftp_over_tls(dir: &Path) -> (ChildGuard, std::net::SocketAddr) {
    let data = dir.join("data");
    support::add_sysop(&data, "N7LEM", "s3cret");
    let config = format!(
        r#"station {{
    id "N7LEM"
    storage "{}"
    sockets "{}"
}}
tls {{
    auto_cert #true
}}
services {{
    bbs {{
        ftp {{ address tcp "127.0.0.1" 0 {{ tls {{}} }} }}
    }}
}}
"#,
        data.display(),
        data.with_file_name("sockets").display()
    );
    let mut child = support::stationd_up(dir, &config, &[]);
    let at = child.bound("ftp", WITHIN);
    (child, at)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ftp_binding_with_tls_takes_no_password_in_the_clear() {
    let dir = tempfile::tempdir().unwrap();
    let (_child, at) = ftp_over_tls(dir.path());
    let stream = tokio::net::TcpStream::connect(at).await.unwrap();
    let mut ftp = Ftp { stream: tokio::io::BufReader::new(stream) };
    assert_eq!(ftp.reply().await, "220 ubb BBS FTP server ready");
    let refused = "534 A TLS connection is required on the control channel";
    assert_eq!(ftp.asks("USER N7LEM").await, refused);
    assert_eq!(ftp.asks("PASS s3cret").await, refused);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ftp_binding_with_tls_lists_only_over_tls_by_pasv_and_by_epsv() {
    use tokio::io::{AsyncReadExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let (_child, at) = ftp_over_tls(dir.path());
    let connector = internet_utils::tls::testing::trust_anything();
    let name = rustls_pki_types::ServerName::try_from("localhost").unwrap();
    let stream = tokio::net::TcpStream::connect(at).await.unwrap();
    let mut plain = Ftp { stream: BufReader::new(stream) };
    assert_eq!(plain.reply().await, "220 ubb BBS FTP server ready");
    assert_eq!(plain.asks("AUTH TLS").await, "234 Upgrading to TLS");
    let control = connector.connect(name.clone(), plain.stream.into_inner()).await.unwrap();
    let mut ftp = Ftp { stream: BufReader::new(control) };
    assert_eq!(ftp.asks("USER N7LEM").await.split(' ').next(), Some("331"));
    assert_eq!(ftp.asks("PASS s3cret").await.split(' ').next(), Some("230"));
    let refused = "534 A TLS connection is required on the data channel";
    assert_eq!(ftp.asks("PASV").await, refused);
    assert_eq!(ftp.asks("EPSV").await, refused);
    assert_eq!(ftp.asks("PBSZ 0").await, "200 OK");
    assert_eq!(ftp.asks("PROT P").await, "200 PROT OK. Securing data channel");
    for command in ["PASV", "EPSV"] {
        let port = passive_port(&ftp.asks(command).await);
        let data = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        assert_eq!(ftp.asks("NLST").await.split(' ').next(), Some("150"), "{command}");
        let mut listing = String::new();
        let mut data = connector.connect(name.clone(), data).await.unwrap();
        data.read_to_string(&mut listing).await.unwrap();
        assert_eq!(listing.lines().collect::<Vec<_>>(), ["N7LEM"], "{command}");
        assert_eq!(ftp.reply().await.split(' ').next(), Some("226"), "{command}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registered_ssh_key_logs_its_owner_in_whatever_its_comment_says() {
    use russh::keys::PrivateKey;
    use russh::keys::ssh_key::private::Ed25519Keypair;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    support::add_sysop(&data, "N7LEM", "s3cret");
    let registered = PrivateKey::from(Ed25519Keypair::from_seed(&[1; 32]));
    let stranger = PrivateKey::from(Ed25519Keypair::from_seed(&[2; 32]));
    let line = format!("{} hiram@shack", registered.public_key().to_openssh().unwrap().trim_end());
    let identities = userd::identity::store::Handle::open(&data.join("identity.db")).unwrap();
    identities
        .update(&urf::station::testing::who("N7LEM"), move |record| record.ssh_keys = line)
        .unwrap();
    let mut child = support::stationd_up(dir.path(), &config(&data), &[]);
    let at = child.bound("ssh", WITHIN);
    let mut admitted = Vec::new();
    for key in [registered, stranger] {
        let config = Arc::new(russh::client::Config::default());
        let mut caller = russh::client::connect(config, at, Trusting).await.unwrap();
        let key = russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), None);
        admitted.push(caller.authenticate_publickey("N7LEM", key).await.unwrap().success());
    }
    assert_eq!(admitted, [true, false]);
}
