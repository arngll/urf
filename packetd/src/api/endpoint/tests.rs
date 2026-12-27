// SPDX-License-Identifier: ISC

use bytes::Bytes;
use jiff::Timestamp;
use urf::arngll;
use urf::arngll::Address;
use urf::arngll::testing::ham;

use super::*;
use crate::listener::Listeners;
use crate::port;

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Packet(Bytes),
    Port,
    Dropped(u64),
}

#[tokio::test(start_paused = true)]
async fn an_endpoint_that_is_closed_gives_its_client_what_it_had_heard_and_then_ends() {
    let listeners = Listeners::default();
    let vhf = port::num(1);
    let bound = listeners.bind_arngll(vhf, ham("KZ2X"), Vec::new(), None);
    let arrivals = listeners.listen_arngll(bound).expect("nobody listens on it yet");
    let received = |packet: arngll::wire::Received| Event::Packet(packet.payload);
    let (events, mut heard) = mpsc::channel(1);
    let endpoint = hearing(arrivals, received, |_| Event::Port, Event::Dropped, events);
    let said = ["one", "two", "three"].map(|text| Bytes::from_static(text.as_bytes()));
    for payload in said.clone() {
        let packet = arngll::wire::Received {
            port: "vhf".parse::<port::Name>().unwrap(),
            at: Timestamp::now(),
            source: Address::parse("N7LEM").unwrap(),
            destination: arngll::wire::Destination::AllStations,
            relayed: None,
            payload,
            reception: None,
            protocol: None,
        };
        listeners.deliver_arngll(&packet, None, vhf);
    }
    tokio::time::sleep(Duration::from_millis(1)).await;
    endpoint.close(Local::Aborted);
    for payload in said {
        assert_eq!(heard.recv().await, Some(Event::Packet(payload)));
    }
    assert_eq!(heard.recv().await, None);
}
