// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use testkit::{ChildGuard, write_file};

mod support;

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
        data.display()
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
    assert_eq!(
        heard(ports.nntp, b"", "\r\n"),
        "200 N7LEM ubbnode NNTP Service Ready (posting ok)\r\n"
    );
    assert_eq!(heard(ports.imap, b"", "\r\n"), "* OK N7LEM IMAP4rev1 ready\r\n");
    assert_eq!(heard(ports.ftp, b"", "\r\n"), "220 ubb BBS FTP server ready\r\n");
    assert_eq!(
        heard(ports.finger, b"\r\n", "(none)\r\n"),
        "Online users at N7LEM:\r\n  (none)\r\n"
    );
    assert_eq!(heard(ports.relay, b"W1AW\r\n", "\r\n"), "Password :\r\n");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    assert_eq!(runtime.block_on(sftp_listing(ports.ssh)), ["bulletins", "personal"]);
    let page = heard(
        ports.http,
        b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        "</html>",
    );
    assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
    assert!(
        page.contains(
            "<h1>N7LEM</h1><p>stationd 0.1.0</p><table><tr><td>Sessions</td><td>0</td></tr>\
             <tr><td>packetd</td><td>not attached</td></tr></table>"
        ),
        "{page}"
    );
}

#[test]
fn the_web_terminal_reaches_the_node_prompt_in_a_process_of_its_own() {
    support::ubbnode();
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
    support::ubbnode();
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
    support::ubbnode();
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
    let secured = urf::tls::testing::trust_anything().connect(name, stream).await.unwrap();
    let (_, session) = secured.get_ref();
    session.peer_certificates().unwrap()[0].to_vec()
}

#[test]
fn every_binding_that_presents_the_station_certificate_presents_the_same_one() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_file(
        dir.path(),
        "stationd.kdl",
        r#"station {
    id "N7LEM"
    storage ":memory:"
}
tls {
    auto_cert #true
}
services {
    telnet { address tcp "127.0.0.1" 0 { tls {} } }
    bbs {
        smtp { address tcp "127.0.0.1" 0 { tls {} } }
    }
}
"#,
    );
    let mut child = support::spawn_stationd(&config, &[], &[]);
    let telnet = child.bound("telnet", WITHIN).port();
    let smtp = child.bound("smtp", WITHIN).port();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (telnet, smtp) =
        runtime.block_on(async { (certificate(telnet).await, certificate(smtp).await) });
    assert!(!telnet.is_empty());
    assert_eq!(telnet, smtp);
}
