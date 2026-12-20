// SPDX-License-Identifier: ISC

use std::process::Stdio;

use testkit::packetd::{Packetd, Station};
use testkit::process::env_path;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;
use urf::dial;
use urf::packet::{Arrival, Endpoint, Handle, Received};
use urf::types::station;
use urf::wire::calls::{Ax25, Bind};
use urf::wire::{Settings, ax25};

mod support;
use support::PATIENCE;

#[test]
#[ignore = "builds libax25 and call: tools/interop.sh"]
fn call_connects_through_lsockemud_to_a_station_on_the_ether_and_exchanges_text() {
    let ax25_apps = env_path("AX25APPS_PREFIX");
    let near = support::Lsockemud::start();
    let station = Station::new("KZ2Y", &near.ether.at).port("vhf", "2m");
    let far = Packetd::start(&near.bins, &near.dir, "kz2y", &station);
    let librax25 = support::librax25();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let echo = Echo::bind(&far.sessions.url(), "KZ2Y").await;
        let echoed = tokio::spawn(echo.answer());

        let mut call = Command::new(ax25_apps.join("bin/call"))
            .args(["-r", "-S", "vhf", "KZ2Y"])
            .env("LD_PRELOAD", librax25.join("librax25.so"))
            .env(rax25_wire::SOCKET_VARIABLE, &near.socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("call starts");
        let mut stdin = call.stdin.take().unwrap();
        let mut stdout = BufReader::new(call.stdout.take().unwrap());

        stdin.write_all(b"hello from call\n").await.unwrap();
        let mut line = String::new();
        timeout(PATIENCE, stdout.read_line(&mut line))
            .await
            .expect("call prints what the far station sends back")
            .unwrap();
        assert_eq!(line, "hello from call\n");

        drop(stdin);
        let mut rest = String::new();
        timeout(PATIENCE, stdout.read_to_string(&mut rest))
            .await
            .expect("call closes its output")
            .unwrap();
        let output = timeout(PATIENCE, call.wait_with_output()).await.expect("call exits").unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{}: {stderr}", output.status);
        assert_eq!(rest, "");
        assert_eq!(stderr, "");

        let echoed = timeout(PATIENCE, echoed).await.expect("the circuit closes").unwrap();
        assert_eq!(echoed.caller, station::Id::try_from("KZ2X-1").unwrap());
        assert_eq!(echoed.heard, b"hello from call\r");
    });
}

struct Echo {
    _client: Handle,
    endpoint: Endpoint<Ax25>,
}

struct Echoed {
    caller: station::Id,
    heard: Vec<u8>,
}

impl Echo {
    async fn bind(sessions: &str, callsign: &str) -> Self {
        let channel = dial::dial(&sessions.parse().unwrap()).await.unwrap();
        let client = Handle::register(channel).await.unwrap();
        let name = ax25::Name::new(station::Id::try_from(callsign).unwrap().into(), vec![]);
        let endpoint =
            client.bind::<Ax25>(Bind { name, backlog: None, answer_time: None }).await.unwrap();
        Self { _client: client, endpoint }
    }

    async fn answer(mut self) -> Echoed {
        let mut rung = loop {
            match self.endpoint.next().await.expect("a call rings") {
                Arrival::Ring(rung) => break rung,
                Arrival::Packet(_)
                | Arrival::Dropped(_)
                | Arrival::PortChanged(_)
                | Arrival::Unanswered(_)
                | Arrival::Abandoned(..)
                | Arrival::Refused(_) => {}
            }
        };
        let mut circuit = rung.answer(Settings::default()).await.expect("the call is answered");
        let caller = circuit.established().remote;
        let mut heard = Vec::new();
        loop {
            match circuit.recv().await {
                Received::Packet(data) => {
                    heard.extend_from_slice(&data);
                    circuit.send(data).await.unwrap();
                }
                Received::Closed(_) => return Echoed { caller, heard },
                Received::Qualified(_)
                | Received::Reset(_)
                | Received::Lost(_)
                | Received::Dropped(_) => {}
            }
        }
    }
}
