// SPDX-License-Identifier: ISC

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use testkit::packetd::{Bins, Ether, Packetd, Station};
use testkit::{ChildGuard, Telnet, free_ports, wait_for_port, write_file};

const WITHIN: Duration = Duration::from_secs(20);

fn sysops(data: &Path) {
    std::fs::create_dir_all(data).unwrap();
    let store = urf::identity::store::Handle::open(&data.join("identity.db")).unwrap();
    for call in ["N7LEM", "KZ2X"] {
        urf::identity::add_sysop(
            &store,
            &mut rand::rng(),
            &urf::test_util::password_hash(),
            &urf::test_util::who(call),
            "s3cret",
        )
        .unwrap();
    }
}

fn stationd(dir: &Path, tnc: &str, callers: &str, operator: u16) -> ChildGuard {
    let data = dir.join("data");
    sysops(&data);
    let config = format!(
        "station {{\n    id \"N7LEM\"\n    storage \"{}\"\n}}\n{tnc}ttylink {{\n{callers}    operator {{\n        address tcp \"127.0.0.1\" {operator}\n        callsign \"KZ2X\"\n        slots 1\n    }}\n}}\n",
        data.display()
    );
    let config = write_file(dir, "stationd.kdl", &config);
    let child = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_stationd")),
        &[config.to_str().unwrap()],
        &dir.join("stationd.log"),
        &[],
    );
    child.says("stationd daemon up", WITHIN);
    wait_for_port("stationd", operator, WITHIN);
    child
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
        let channel = session.channel_open_session().await.unwrap();
        channel.request_shell(true).await.unwrap();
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
    let [operator, callers] = free_ports::<2>();
    let address = format!("    address tcp \"127.0.0.1\" {callers}\n");
    let _stationd = stationd(dir.path(), "", &address, operator);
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
    notice_from(&operator.hears("\r\n").await, "\x07*** TTY-Link call from W1AW by telnet at ");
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

fn ax25(bins: &Bins, from: &str, sessions: &str, seconds: &str, send: Option<&str>) -> String {
    let mut args = vec![
        "N7LEM-4",
        "--from",
        from,
        "--port",
        "vhf",
        "--sessions",
        sessions,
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
#[ignore = "stands a live packetd up: tools/interop.sh"]
async fn an_ax25_caller_finds_the_operator_away_then_available_then_busy() {
    let bins = Arc::new(Bins::from_env());
    let dir = tempfile::tempdir().unwrap();
    let ether = Ether::start(&bins, dir.path(), &["2m"]);
    let n7lem = Packetd::start(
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
    let [operator] = free_ports::<1>();
    let tnc = format!("tnc {{\n    address {}\n}}\n", n7lem.sessions.kdl());
    let _stationd = stationd(dir.path(), &tnc, "    address ax25 \"N7LEM-4\"\n", operator);
    let sessions = vk2dot.sessions.url();

    let away = {
        let (bins, sessions) = (bins.clone(), sessions.clone());
        tokio::task::spawn_blocking(move || ax25(&bins, "VK2DOT", &sessions, "3", None))
    };
    assert_eq!(away.await.unwrap(), "The operator is away.  Leave mail for KZ2X at N7LEM.\n");

    let mut operator = Operator::connects(operator).await;
    let talking = {
        let (bins, sessions) = (bins.clone(), sessions.clone());
        tokio::task::spawn_blocking(move || ax25(&bins, "VK2DOT", &sessions, "8", Some("hello")))
    };
    notice_from(&operator.hears("\r\n").await, "\x07*** TTY-Link call from VK2DOT by AX.25 at ");
    assert_eq!(operator.hears("hello\r\n").await, "hello\r\n");
    operator.types("hi\r").await;
    assert_eq!(operator.hears("hi\r\n").await, "hi\r\n");

    let busy = {
        let (bins, sessions) = (bins.clone(), sessions.clone());
        tokio::task::spawn_blocking(move || ax25(&bins, "VK2DOT-1", &sessions, "3", None))
    };
    assert_eq!(busy.await.unwrap(), "The operator is busy.  Leave mail for KZ2X at N7LEM.\n");

    assert_eq!(talking.await.unwrap(), "Welcome to TTY-Link at N7LEM\nhi\n");
    assert_eq!(operator.hears("*** VK2DOT disconnected\r\n").await, "*** VK2DOT disconnected\r\n");

    let again = tokio::task::spawn_blocking(move || ax25(&bins, "VK2DOT-2", &sessions, "3", None));
    assert_eq!(again.await.unwrap(), "Welcome to TTY-Link at N7LEM\n");
    notice_from(&operator.hears("\r\n").await, "\x07*** TTY-Link call from VK2DOT-2 by AX.25 at ");
}
