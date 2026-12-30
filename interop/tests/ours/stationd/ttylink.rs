// SPDX-License-Identifier: ISC

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use testkit::packetd::{Bins, Ether, Packetd, Station};
use testkit::{ChildGuard, Telnet};

use interop::stationd as support;

const WITHIN: Duration = Duration::from_secs(20);

fn stationd(dir: &Path, tnc: &str, callers: &str) -> (ChildGuard, u16) {
    let data = dir.join("data");
    for call in ["N7LEM", "KZ2X"] {
        support::add_sysop(&data, call, "s3cret");
    }
    let config = format!(
        "station {{\n    id \"N7LEM\"\n    storage \"{}\"\n    sockets \"{}\"\n}}\n{tnc}ttylink {{\n{callers}    operator {{\n        address tcp \"127.0.0.1\" 0\n        callsign \"KZ2X\"\n        slots 1\n    }}\n}}\n",
        data.display(),
        dir.join("sockets").display()
    );
    let mut child = support::stationd_up(dir, &config, &[]);
    let operator = child.bound("ttylink.operator", WITHIN).port();
    (child, operator)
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

async fn logs_in(port: u16, call: &str) -> Option<russh::client::Handle<Trusting>> {
    let config = Arc::new(russh::client::Config::default());
    let mut session = russh::client::connect(config, ("127.0.0.1", port), Trusting).await.unwrap();
    let auth = session.authenticate_password(call, "s3cret").await.unwrap();
    auth.success().then_some(session)
}

struct Operator {
    _session: russh::client::Handle<Trusting>,
    channel: russh::Channel<russh::client::Msg>,
    heard: Vec<u8>,
}

impl Operator {
    async fn connects(port: u16) -> Self {
        let session = logs_in(port, "KZ2X").await.expect("the operator logs in");
        let mut channel = session.channel_open_session().await.unwrap();
        channel.request_shell(true).await.unwrap();
        let answered = tokio::time::timeout(WITHIN, channel.wait()).await;
        assert!(
            matches!(answered, Ok(Some(russh::ChannelMsg::Success))),
            "the operator's shell is answered: {answered:?}"
        );
        Self { _session: session, channel, heard: Vec::new() }
    }

    async fn hears(&mut self, needle: &str) -> String {
        let waited = tokio::time::timeout(WITHIN, async {
            loop {
                let text = String::from_utf8_lossy(&self.heard).into_owned();
                if let Some(at) = text.find(needle) {
                    self.heard.drain(..at + needle.len());
                    return text[..at + needle.len()].to_owned();
                }
                match self.channel.wait().await {
                    Some(russh::ChannelMsg::Data { data }) => self.heard.extend_from_slice(&data),
                    Some(_) => {}
                    None => return text,
                }
            }
        })
        .await;
        waited.unwrap_or_else(|_| {
            panic!("no {needle:?} in {:?}", String::from_utf8_lossy(&self.heard))
        })
    }

    async fn types(&self, text: &str) {
        self.channel.data(text.as_bytes()).await.unwrap();
    }
}

fn notice_from(notice: &str, prefix: &str) {
    let at = notice
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix("\r\n"))
        .unwrap_or_else(|| panic!("{notice:?} is no notice that starts {prefix:?}"));
    jiff::civil::DateTime::strptime("%Y-%m-%d %H:%MZ", at)
        .unwrap_or_else(|e| panic!("{at:?} is no time: {e}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_telnet_caller_talks_to_the_operator_who_logged_in_over_ssh() {
    let dir = tempfile::tempdir().unwrap();
    let (mut stationd, operator) = stationd(dir.path(), "", "    address tcp \"127.0.0.1\" 0\n");
    let callers = stationd.bound("ttylink", WITHIN).port();
    assert!(logs_in(operator, "N7LEM").await.is_none(), "only the operator logs in");

    let mut operator = Operator::connects(operator).await;
    let mut caller = tokio::task::spawn_blocking(move || {
        let mut caller = Telnet::connect(callers, WITHIN);
        caller.expect("user: ", WITHIN);
        caller.say("W1AW");
        caller.expect("Welcome to TTY-Link at N7LEM\r\n", WITHIN);
        caller
    })
    .await
    .unwrap();
    notice_from(&operator.hears("\r\n").await, "\x07*** TTY-Link call from W1AW by Telnet at ");
    caller.say("hello");
    assert_eq!(operator.hears("hello\r\n").await, "hello\r\n");
    operator.types("hi\r").await;
    let heard = tokio::task::spawn_blocking(move || {
        let heard = caller.expect("hi\r\n", WITHIN);
        drop(caller);
        heard
    })
    .await
    .unwrap();
    assert_eq!(heard, "hello\r\nhi\r\n");
    assert_eq!(
        operator.hears("*** W1AW disconnected\r\n").await,
        "hi\r\n*** W1AW disconnected\r\n"
    );
}

fn ax25(bins: &Bins, from: &str, client_socket: &str, seconds: &str, send: Option<&str>) -> String {
    let mut args = vec![
        "N7LEM-4",
        "--from",
        from,
        "--port",
        "vhf",
        "--client",
        client_socket,
        "--seconds",
        seconds,
    ];
    args.extend(send.iter().flat_map(|line| ["--send", line]));
    let deadline = Instant::now() + WITHIN;
    loop {
        let (ok, stdout, stderr) = bins.place_call(&args);
        if ok && !stdout.is_empty() {
            return stdout.replace('\r', "\n");
        }
        assert!(Instant::now() < deadline, "no AX.25 call: {stdout:?} {stderr}");
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ax25_caller_finds_the_operator_away_then_available_then_busy() {
    let bins = Arc::new(Bins::from_env());
    let dir = tempfile::tempdir().unwrap();
    let ether = Ether::start(&bins, dir.path(), &["2m"]);
    let n7lem = Packetd::configured(
        &bins,
        dir.path(),
        "n7lem",
        &Station::new("N7LEM", &ether.at).port("vhf", "2m"),
    );
    let vk2dot = Packetd::start(
        &bins,
        dir.path(),
        "vk2dot",
        &Station::new("VK2DOT", &ether.at).port("vhf", "2m"),
    );
    let (_stationd, operator) =
        stationd(dir.path(), &n7lem.tnc(), "    address ax25 \"N7LEM-4\"\n");
    let client_socket = vk2dot.client.url();

    let away = {
        let (bins, client_socket) = (bins.clone(), client_socket.clone());
        tokio::task::spawn_blocking(move || ax25(&bins, "VK2DOT", &client_socket, "3", None))
    };
    assert_eq!(away.await.unwrap(), "The operator is away.  Leave mail for KZ2X at N7LEM.\n");

    let mut operator = Operator::connects(operator).await;
    let talking = {
        let (bins, client_socket) = (bins.clone(), client_socket.clone());
        tokio::task::spawn_blocking(move || {
            ax25(&bins, "VK2DOT", &client_socket, "8", Some("hello"))
        })
    };
    notice_from(&operator.hears("\r\n").await, "\x07*** TTY-Link call from VK2DOT by AX.25 at ");
    assert_eq!(operator.hears("hello\r\n").await, "hello\r\n");
    operator.types("hi\r").await;
    assert_eq!(operator.hears("hi\r\n").await, "hi\r\n");

    let busy = {
        let (bins, client_socket) = (bins.clone(), client_socket.clone());
        tokio::task::spawn_blocking(move || ax25(&bins, "VK2DOT-1", &client_socket, "3", None))
    };
    assert_eq!(busy.await.unwrap(), "The operator is busy.  Leave mail for KZ2X at N7LEM.\n");

    assert_eq!(talking.await.unwrap(), "Welcome to TTY-Link at N7LEM\nhi\n");
    assert_eq!(operator.hears("*** VK2DOT disconnected\r\n").await, "*** VK2DOT disconnected\r\n");

    let again =
        tokio::task::spawn_blocking(move || ax25(&bins, "VK2DOT-2", &client_socket, "3", None));
    assert_eq!(again.await.unwrap(), "Welcome to TTY-Link at N7LEM\n");
    notice_from(&operator.hears("\r\n").await, "\x07*** TTY-Link call from VK2DOT-2 by AX.25 at ");
}
