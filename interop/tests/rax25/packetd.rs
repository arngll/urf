// SPDX-License-Identifier: ISC

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use tokio::sync::mpsc;
use urf::ax25::codec::xid::HdlcOptions;
use urf::ax25::wire::{Ended, Functions, Parameters, XidAnswer};
use urf::monitor::wire::Observed;
use urf::packet::Closed;
use urf::packet::calls::{Ax25, Cause};
use urf_protocol::ax25::UnnumberedKind::{self, Disc, Sabm, Sabme, Ua, Xid};

use interop::packetd as support;
use support::{
    ChildGuard, LogDir, Packetd, Station, Taken, ax25_dial, ax25_listen, ax25_query, bins,
    client_at, connected, free_ports, ipmodemd, listening, log_dir, soon, unnumbered, until,
    until_async, watch,
};
use testkit::process::{env_path, spawn_command};

const OURS: &str = "N7LEM";
const THEIRS: &str = "NJ7P";
const TIMERS: &str = "t1 \"2s\"\nt2 \"200ms\"";
const PIECES: usize = 40;
const WITHIN: Duration = Duration::from_secs(120);

fn rax25(program: &str) -> Command {
    Command::new(env_path("RAX25_BIN").join(program))
}

struct Pair {
    dir: LogDir,
    client_socket: String,
    kiss_port: u16,
    children: Vec<ChildGuard>,
}

impl Pair {
    fn start(their_version: &str) -> Self {
        let dir = log_dir();
        let bins = bins();
        let (mut modem, at) = ipmodemd::Config::serving()
            .kiss_listen("link", THEIRS, 0)
            .start(&bins, &dir.join("ipmodemd.log"));
        let kiss_port = modem.bound("socket.link", Duration::from_secs(10)).port();
        let station = Station::new(OURS, &at)
            .port_with("kiss", "link", TIMERS)
            .block(&format!("peers {{\n    \"{THEIRS}\" \"{their_version}\"\n}}"));
        let packetd = Packetd::start(&bins, &dir, "packetd", &station);
        let client_socket = packetd.client.url();
        Self { dir, client_socket, kiss_port, children: vec![modem, packetd.child] }
    }

    fn losing_a_tenth_each_way(their_version: &str) -> Self {
        let mut pair = Self::start(their_version);
        let [port] = free_ports();
        let mut proxy = rax25("kiss_loss_proxy");
        proxy
            .args(["--listen", &format!("127.0.0.1:{port}")])
            .args(["--modem", &format!("tcp://127.0.0.1:{}", pair.kiss_port)])
            .args(["--tx-drop", "10", "--rx-drop", "10", "--seed", "1"]);
        pair.children.push(spawn_command(proxy, &pair.dir.join("kiss_loss_proxy.log")));
        listens_on(port);
        pair.kiss_port = port;
        pair
    }

    fn run(&self, program: &str, flags: &[&str], dst: Option<&str>, stdin: Stdio) -> ChildGuard {
        let mut command = rax25(program);
        command
            .args(["-p", &format!("tcp://127.0.0.1:{}", self.kiss_port)])
            .args(["-s", THEIRS, "-v", "debug", "--srt", "2s"])
            .args(flags)
            .args(dst)
            .stdin(stdin);
        spawn_command(command, &self.dir.join(format!("{program}.log")))
    }

    async fn call_their_server(&self, flags: &[&str]) {
        let server = self.run("async_server", flags, None, Stdio::null());
        server.says("Awaiting connection", Duration::from_secs(10));
        let dial = ax25_dial(THEIRS, OURS, "kiss");
        let mut taken: Taken<Ax25> = connected(&self.client_socket, dial).await;
        for n in 0..PIECES {
            taken.write(piece(n)).await;
        }
        let mut heard = String::new();
        while echoed(&heard).len() < everything().len() {
            heard.push_str(&hear(&mut taken).await);
        }
        assert!(heard.starts_with("Welcome to the server!\n"), "{heard}");
        assert_eq!(echoed(&heard), everything());
        taken.hang_up().await;
        server.says("End of main loop", Duration::from_secs(10));
    }

    async fn answer_their_client(&self, flags: &[&str]) {
        let listener = listening(&self.client_socket, ax25_listen(OURS)).await;
        let (stdin, mut typed) = std::io::pipe().unwrap();
        let client = self.run("async_client", flags, Some(OURS), stdin.into());
        let mut taken = listener.accept().await;
        typed.write_all(everything().as_bytes()).unwrap();
        for n in 0..PIECES {
            taken.write(piece(n)).await;
        }
        let mut heard = String::new();
        while heard.len() < everything().len() {
            heard.push_str(&hear(&mut taken).await);
        }
        assert_eq!(heard, everything());
        until_async(
            WITHIN,
            |told| format!("rax25 printed only {told}"),
            async || if client.told() == everything() { Ok(()) } else { Err(client.told()) },
        )
        .await;
        drop(typed);
        let closed = support::closed(&mut taken).await;
        assert_eq!(closed, Closed::Ended(Cause::Protocol(Ended::Disconnected)));
    }
}

fn listens_on(port: u16) {
    let listening = format!(":{port:04X} 00000000:0000 0A");
    until(
        Duration::from_secs(10),
        |()| format!("nothing listens on port {port}"),
        || {
            let sockets = std::fs::read_to_string("/proc/net/tcp").unwrap();
            sockets.contains(&listening).then_some(()).ok_or(())
        },
    );
}

fn piece(n: usize) -> String {
    format!("[{n:04}{}]", "abcdefghij".repeat(18))
}

fn everything() -> String {
    (0..PIECES).map(piece).collect()
}

fn echoed(heard: &str) -> String {
    heard
        .split("Got <")
        .skip(1)
        .filter_map(|rest| rest.split_once(">\n"))
        .map(|(got, _)| got)
        .collect()
}

async fn hear(taken: &mut Taken<Ax25>) -> String {
    let data = taken.hear().await.expect("the link stays up");
    String::from_utf8(data.to_vec()).unwrap()
}

async fn unnumbered_until_quiet(
    frames: &mut mpsc::Receiver<Observed>,
) -> Vec<(UnnumberedKind, bool)> {
    let mut seen = Vec::new();
    while let Ok(Some(frame)) = tokio::time::timeout(Duration::from_secs(1), frames.recv()).await {
        seen.push(frame);
    }
    unnumbered(&seen)
}

async fn calling_their_server(their_version: &str, flags: &[&str]) -> Vec<(UnnumberedKind, bool)> {
    let pair = Pair::start(their_version);
    let mut frames = watch(&pair.client_socket).await;
    tokio::time::timeout(WITHIN, pair.call_their_server(flags)).await.expect("in time");
    unnumbered_until_quiet(&mut frames).await
}

async fn answering_their_client(
    their_version: &str,
    flags: &[&str],
) -> Vec<(UnnumberedKind, bool)> {
    let pair = Pair::start(their_version);
    let mut frames = watch(&pair.client_socket).await;
    tokio::time::timeout(WITHIN, pair.answer_their_client(flags)).await.expect("in time");
    unnumbered_until_quiet(&mut frames).await
}

const XID: [(UnnumberedKind, bool); 2] = [(Xid, true), (Xid, false)];
const MODULO_8: [(UnnumberedKind, bool); 2] = [(Sabm, true), (Ua, false)];
const MODULO_128: [(UnnumberedKind, bool); 2] = [(Sabme, true), (Ua, false)];
const HANG_UP: [(UnnumberedKind, bool); 2] = [(Disc, true), (Ua, false)];

#[tokio::test(flavor = "multi_thread")]
async fn a_call_to_their_server_at_version_2_0_is_carried_at_modulo_8() {
    let seen = calling_their_server("v20", &[]).await;
    assert_eq!(seen, [MODULO_8, HANG_UP].concat());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_to_their_server_settles_modulo_128_by_xid() {
    let seen = calling_their_server("auto", &[]).await;
    assert_eq!(seen, [XID, MODULO_128, HANG_UP].concat());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_to_their_server_without_srej_settles_modulo_128_by_xid() {
    let seen = calling_their_server("auto", &["--no-srej"]).await;
    assert_eq!(seen, [XID, MODULO_128, HANG_UP].concat());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_to_their_server_may_send_its_xid_once_it_is_up() {
    let seen = calling_their_server("v22-", &[]).await;
    assert_eq!(seen, [MODULO_128, XID, HANG_UP].concat());
}

#[tokio::test(flavor = "multi_thread")]
async fn their_server_says_what_it_can_do_when_it_is_asked_without_a_call() {
    let pair = Pair::start("auto");
    let server = pair.run("async_server", &[], None, Stdio::null());
    server.says("Awaiting connection", Duration::from_secs(10));
    let client = client_at(&pair.client_socket).await;
    let _endpoint = client.bind::<Ax25>(ax25_listen(OURS)).await.unwrap();
    let queried = soon(client.query(ax25_query(THEIRS, OURS, "kiss"))).await.unwrap();
    let functions = HdlcOptions::SREJ_MULTIFRAME | HdlcOptions::MOD128;
    assert_eq!(
        queried.answer,
        XidAnswer::Named(Parameters {
            functions: Some(Functions::of(functions)),
            receive_info: Some(256),
            receive_window: Some(32),
            t1: Some(Duration::from_secs(3)),
            n2: Some(10),
            compression: false,
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_from_their_client_is_carried_at_modulo_8() {
    let seen = answering_their_client("auto", &[]).await;
    assert_eq!(seen, [MODULO_8, HANG_UP].concat());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_from_their_client_is_carried_at_modulo_128() {
    let seen = answering_their_client("auto", &["-e"]).await;
    assert_eq!(seen, [MODULO_128, HANG_UP].concat());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_from_their_client_settles_modulo_128_by_xid() {
    let seen = answering_their_client("auto", &["--xid"]).await;
    assert_eq!(seen, [XID, MODULO_128, XID, HANG_UP].concat());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_from_their_client_settles_modulo_8_with_srej_by_xid() {
    let seen = answering_their_client("auto", &["--xid", "--no-extended"]).await;
    assert_eq!(seen, [XID, MODULO_8, XID, HANG_UP].concat());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_from_their_client_may_send_its_xid_once_it_is_up() {
    let seen = answering_their_client("auto", &["-e", "--xid", "--xid-after-connect"]).await;
    assert_eq!(seen, [MODULO_128, XID, HANG_UP].concat());
}

#[tokio::test(flavor = "multi_thread")]
async fn their_client_falls_back_to_modulo_8_where_we_speak_version_2_0_to_it() {
    let seen = answering_their_client("v20", &["--xid"]).await;
    assert_eq!(seen, [XID, MODULO_8, XID, HANG_UP].concat());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_to_their_server_recovers_by_rej_what_the_channel_loses() {
    let pair = Pair::losing_a_tenth_each_way("v20");
    tokio::time::timeout(WITHIN, pair.call_their_server(&[])).await.expect("in time");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_to_their_server_recovers_by_srej_what_the_channel_loses() {
    let pair = Pair::losing_a_tenth_each_way("v22");
    tokio::time::timeout(WITHIN, pair.call_their_server(&[])).await.expect("in time");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_from_their_client_recovers_by_rej_what_the_channel_loses() {
    let pair = Pair::losing_a_tenth_each_way("auto");
    tokio::time::timeout(WITHIN, pair.answer_their_client(&[])).await.expect("in time");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_from_their_client_recovers_by_srej_at_modulo_8_what_the_channel_loses() {
    let pair = Pair::losing_a_tenth_each_way("auto");
    let flags = &["--xid", "--no-extended"];
    tokio::time::timeout(WITHIN, pair.answer_their_client(flags)).await.expect("in time");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_from_their_client_recovers_by_srej_at_modulo_128_what_the_channel_loses() {
    let pair = Pair::losing_a_tenth_each_way("auto");
    tokio::time::timeout(WITHIN, pair.answer_their_client(&["--xid"])).await.expect("in time");
}
