// SPDX-License-Identifier: ISC

use std::time::Duration;

use interop::packetd as support;
use support::{
    Axinetd, Packetd, Station, ax25_dial, ax25_listen, bins, connected, listening, log_dir, soon,
    station, tail,
};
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
        let listener = listening(&far.sessions.url(), ax25_listen("N7LEM")).await;
        let sessions = near.sessions.url();
        let call = connected::<Ax25>(&sessions, ax25_dial("N7LEM", "VK2DOT", "inet"));
        let both_up = async { tokio::join!(call, listener.accept()) };
        let up = tokio::time::timeout(Duration::from_secs(30), both_up).await;
        let (mut caller, mut answered) = up.unwrap_or_else(|_| {
            let logs = ["axinetd-near", "near", "axinetd-far", "far"]
                .map(|name| format!("{name}:\n{}", tail(&dir.join(format!("{name}.log")))));
            panic!("the call was not answered\n{}", logs.join("\n"))
        });
        assert_eq!(answered.remote(), station("VK2DOT"));

        answered.say("hello from N7LEM").await;
        assert_eq!(soon(caller.hear_line()).await, "hello from N7LEM\r");
        caller.say("hello from VK2DOT").await;
        assert_eq!(soon(answered.hear_line()).await, "hello from VK2DOT\r");
        soon(caller.hang_up()).await;
        assert_eq!(soon(answered.hear()).await, None);
    });
}
