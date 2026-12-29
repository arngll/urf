// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::Duration;

use interop::packetd as support;
use support::{
    Address, ChildGuard, LONG_TIMERS, LogDir, Packetd, Station, Taken, ax25_dial, ax25_listen,
    ax25_ui, bins, client_at, connected, drain, free_ports, ipmodemd, listening, log_dir, log_says,
    soon, station, tail, watch,
};
use urf::monitor::Frame;
use urf::packet::calls::Ax25;

const TO_BIND: Duration = Duration::from_secs(10);

const TAKES_STRANGERS: &str = r#"
socket "udp0" bind udp "127.0.0.1" 0
channel "inet" {
    route "*" udp "udp0" "*"
}
"#;

fn with_a_route_to(station: &str, port: u16) -> String {
    format!(
        r#"
socket "udp0" bind udp "127.0.0.1" 0
channel "inet" {{
    route "{station}" udp "udp0" "127.0.0.1" {port}
}}
"#
    )
}

struct Udp {
    near: u16,
    kz2x: u16,
    unnamed: u16,
}

fn with_routes_to_kz2x_and_an_unnamed_station(Udp { near, kz2x, unnamed }: &Udp) -> String {
    format!(
        r#"
socket "udp0" bind udp "127.0.0.1" {near}
channel "inet" {{
    route "kz2x" udp "udp0" "127.0.0.1" {kz2x}
    route "*" udp "udp0" "127.0.0.1" {unnamed}
}}
"#
    )
}

async fn vk2dot_calls_n7lem(
    near: &Packetd,
    far: &Packetd,
    dir: &Path,
    logs: &[&str],
) -> (Taken<Ax25>, Taken<Ax25>) {
    let listener = listening(&far.sessions.url(), ax25_listen("N7LEM")).await;
    let sessions = near.sessions.url();
    let call = connected::<Ax25>(&sessions, ax25_dial("N7LEM", "VK2DOT", "inet"));
    let both_up = async { tokio::join!(call, listener.accept()) };
    let up = tokio::time::timeout(Duration::from_secs(30), both_up).await;
    let (caller, answered) = up.unwrap_or_else(|_| {
        let logs: Vec<String> = logs
            .iter()
            .map(|name| format!("{name}:\n{}", tail(&dir.join(format!("{name}.log")))))
            .collect();
        panic!("the call was not answered\n{}", logs.join("\n"))
    });
    assert_eq!(answered.remote(), station("VK2DOT"));
    (caller, answered)
}

fn sent_by(src: &str, frames: &[Frame]) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| frame.src == station(src))
        .map(|frame| format!("{}>{} {}", frame.src, frame.dst, frame.control))
        .collect()
}

#[test]
fn a_station_calls_one_its_file_names_and_is_answered_there_as_a_stranger() {
    let dir = log_dir();
    let bins = bins();
    let (mut far_ipmodemd, far_modem) =
        ipmodemd::Config::start_with_file(&bins, &dir.join("ipmodemd-far.log"), TAKES_STRANGERS);
    let port = far_ipmodemd.bound("socket.udp0", TO_BIND).port();
    let (_near_ipmodemd, near_modem) = ipmodemd::Config::start_with_file(
        &bins,
        &dir.join("ipmodemd-near.log"),
        &with_a_route_to("n7lem", port),
    );
    let far = Station::new("N7LEM", &far_modem).port("inet", "inet");
    let far = Packetd::start(&bins, &dir, "far", &far);
    let near = Station::new("VK2DOT", &near_modem).port("inet", "inet");
    let near = Packetd::start(&bins, &dir, "near", &near);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let logs = ["ipmodemd-near", "near", "ipmodemd-far", "far"];
        let (mut caller, mut answered) = vk2dot_calls_n7lem(&near, &far, &dir, &logs).await;

        answered.say("hello from N7LEM").await;
        assert_eq!(soon(caller.hear_line()).await, "hello from N7LEM\r");
        caller.say("hello from VK2DOT").await;
        assert_eq!(soon(answered.hear_line()).await, "hello from VK2DOT\r");
        soon(caller.hang_up()).await;
        assert_eq!(soon(answered.hear()).await, None);
    });
}

struct Three {
    dir: LogDir,
    near: Packetd,
    far: Packetd,
    other: Packetd,
    _ipmodemds: [ChildGuard; 3],
}

fn vk2dot_with_a_route_to_kz2x_and_none_to_n7lem() -> Three {
    let dir = log_dir();
    let bins = bins();
    let [near] = free_ports::<1>();
    let ipmodemd = |name: &str, file: &str| {
        ipmodemd::Config::start_with_file(&bins, &dir.join(format!("ipmodemd-{name}.log")), file)
    };
    let (mut far_ipmodemd, far_modem) = ipmodemd("far", &with_a_route_to("vk2dot", near));
    let (mut other_ipmodemd, other_modem) = ipmodemd("other", TAKES_STRANGERS);
    let udp = Udp {
        near,
        kz2x: other_ipmodemd.bound("socket.udp0", TO_BIND).port(),
        unnamed: far_ipmodemd.bound("socket.udp0", TO_BIND).port(),
    };
    let (near_ipmodemd, near_modem) =
        ipmodemd("near", &with_routes_to_kz2x_and_an_unnamed_station(&udp));
    let packetd = |name: &str, call: &str, modem: &Address| {
        let station = Station::new(call, modem).port_with("inet", "inet", LONG_TIMERS);
        Packetd::start(&bins, &dir, name, &station)
    };
    let far = packetd("far", "N7LEM", &far_modem);
    let other = packetd("other", "KZ2X", &other_modem);
    let near = packetd("near", "VK2DOT", &near_modem);
    Three { dir, near, far, other, _ipmodemds: [near_ipmodemd, far_ipmodemd, other_ipmodemd] }
}

#[test]
fn a_call_to_a_station_no_route_names_and_not_heard_reaches_no_address_and_fails() {
    let three = vk2dot_with_a_route_to_kz2x_and_none_to_n7lem();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut far_frames = runtime.block_on(watch(&three.far.sessions.url()));
    let mut other_frames = runtime.block_on(watch(&three.other.sessions.url()));

    let failed = runtime.block_on(async {
        let (from, dial) = ax25_dial("N7LEM", "VK2DOT", "inet");
        let client = client_at(&three.near.sessions.url()).await;
        let call = client.dial::<Ax25>(from, dial).await.unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(5), call.connected()).await;
        ended.expect("the call ends").err().map(|why| why.to_string())
    });
    assert_eq!(failed.as_deref(), Some("no route"));
    let log = three.dir.join("near.log");
    let reason = "no route names N7LEM and it has not been heard";
    assert!(log_says(&log, reason, Duration::from_secs(5)), "{}", tail(&log));

    assert_eq!(drain(&runtime, &mut far_frames), [], "what reached N7LEM");
    assert_eq!(drain(&runtime, &mut other_frames), [], "what reached KZ2X");
}

#[test]
fn a_station_no_route_names_is_called_at_the_address_it_was_heard_from() {
    let three = vk2dot_with_a_route_to_kz2x_and_none_to_n7lem();
    let Three { dir, near, far, other, .. } = &three;
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut near_frames = runtime.block_on(watch(&near.sessions.url()));
    let mut far_frames = runtime.block_on(watch(&far.sessions.url()));
    let mut other_frames = runtime.block_on(watch(&other.sessions.url()));
    runtime.block_on(async {
        let n7lem = client_at(&far.sessions.url()).await;
        n7lem.send(ax25_ui("VK2DOT", "N7LEM", "inet", b"hello")).await.expect("a UI frame is sent");
        soon(near_frames.recv()).await.expect("N7LEM is heard");

        let logs = ["ipmodemd-near", "near", "ipmodemd-far", "far", "ipmodemd-other", "other"];
        let (mut caller, mut answered) = vk2dot_calls_n7lem(near, far, dir, &logs).await;
        caller.say("hello from VK2DOT").await;
        assert_eq!(soon(answered.hear_line()).await, "hello from VK2DOT\r");
        answered.say("hello from N7LEM").await;
        assert_eq!(soon(caller.hear_line()).await, "hello from N7LEM\r");
        soon(caller.hang_up()).await;
        assert_eq!(soon(answered.hear()).await, None);
    });

    let whole_call = [
        "VK2DOT>N7LEM XID p",
        "VK2DOT>N7LEM SABME p",
        "VK2DOT>N7LEM I s0 r0",
        "VK2DOT>N7LEM DISC p",
    ];
    let near_saw = drain(&runtime, &mut near_frames);
    assert_eq!(sent_by("VK2DOT", &near_saw), whole_call, "what VK2DOT transmitted");
    let far_saw = drain(&runtime, &mut far_frames);
    assert_eq!(sent_by("VK2DOT", &far_saw), whole_call, "what reached N7LEM");
    assert_eq!(drain(&runtime, &mut other_frames), [], "what reached KZ2X");
}
