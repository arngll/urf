// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::Duration;

use interop::packetd as support;
use support::{
    Axinetd, LONG_TIMERS, Packetd, Station, Taken, ax25_dial, ax25_listen, bins, connected, drain,
    listening, log_dir, soon, station, tail, watch,
};
use urf::types::ax25::Frame;
use urf::wire::calls::Ax25;

const TO_BIND: Duration = Duration::from_secs(10);

const TAKES_STRANGERS: &str = r#"
socket "udp0" bind udp "127.0.0.1" 0
channel "inet" {
    route "*" udp "udp0" "*"
}
"#;

fn with_a_route_to_n7lem(port: u16) -> String {
    format!(
        r#"
socket "udp0" bind udp "127.0.0.1" 0
channel "inet" {{
    route "n7lem" udp "udp0" "127.0.0.1" {port}
}}
"#
    )
}

fn with_routes_to_kz2x_and_an_unnamed_station(kz2x: u16, unnamed: u16) -> String {
    format!(
        r#"
socket "udp0" bind udp "127.0.0.1" 0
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
    let (mut far_axinetd, far_modem) =
        Axinetd::start_with_file(&bins, &dir.join("axinetd-far.log"), TAKES_STRANGERS);
    let port = far_axinetd.bound("socket.udp0", TO_BIND).port();
    let (_near_axinetd, near_modem) = Axinetd::start_with_file(
        &bins,
        &dir.join("axinetd-near.log"),
        &with_a_route_to_n7lem(port),
    );
    let far = Station::new("N7LEM", &far_modem).port("inet", "inet");
    let far = Packetd::start(&bins, &dir, "far", &far);
    let near = Station::new("VK2DOT", &near_modem).port("inet", "inet");
    let near = Packetd::start(&bins, &dir, "near", &near);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let logs = ["axinetd-near", "near", "axinetd-far", "far"];
        let (mut caller, mut answered) = vk2dot_calls_n7lem(&near, &far, &dir, &logs).await;

        answered.say("hello from N7LEM").await;
        assert_eq!(soon(caller.hear_line()).await, "hello from N7LEM\r");
        caller.say("hello from VK2DOT").await;
        assert_eq!(soon(answered.hear_line()).await, "hello from VK2DOT\r");
        soon(caller.hang_up()).await;
        assert_eq!(soon(answered.hear()).await, None);
    });
}

#[test]
fn a_call_to_a_station_no_route_names_goes_to_every_address_until_the_station_answers() {
    let dir = log_dir();
    let bins = bins();
    let (mut far_axinetd, far_modem) =
        Axinetd::start_with_file(&bins, &dir.join("axinetd-far.log"), TAKES_STRANGERS);
    let (mut other_axinetd, other_modem) =
        Axinetd::start_with_file(&bins, &dir.join("axinetd-other.log"), TAKES_STRANGERS);
    let far_port = far_axinetd.bound("socket.udp0", TO_BIND).port();
    let other_port = other_axinetd.bound("socket.udp0", TO_BIND).port();
    let (_near_axinetd, near_modem) = Axinetd::start_with_file(
        &bins,
        &dir.join("axinetd-near.log"),
        &with_routes_to_kz2x_and_an_unnamed_station(other_port, far_port),
    );
    let far = Station::new("N7LEM", &far_modem).port_with("inet", "inet", LONG_TIMERS);
    let far = Packetd::start(&bins, &dir, "far", &far);
    let other = Station::new("KZ2X", &other_modem).port_with("inet", "inet", LONG_TIMERS);
    let other = Packetd::start(&bins, &dir, "other", &other);
    let near = Station::new("VK2DOT", &near_modem).port_with("inet", "inet", LONG_TIMERS);
    let near = Packetd::start(&bins, &dir, "near", &near);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut near_frames = runtime.block_on(watch(&near.sessions.url()));
    let mut far_frames = runtime.block_on(watch(&far.sessions.url()));
    let mut other_frames = runtime.block_on(watch(&other.sessions.url()));
    runtime.block_on(async {
        let logs = ["axinetd-near", "near", "axinetd-far", "far", "axinetd-other", "other"];
        let (mut caller, mut answered) = vk2dot_calls_n7lem(&near, &far, &dir, &logs).await;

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
    let other_saw = drain(&runtime, &mut other_frames);
    assert_eq!(other_saw.len(), 1, "frames at KZ2X: {other_saw:?}");
    assert_eq!(sent_by("VK2DOT", &other_saw), ["VK2DOT>N7LEM XID p"], "what reached KZ2X");
}
