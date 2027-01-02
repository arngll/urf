// SPDX-License-Identifier: ISC

use urf::ax25::wire::{Ended, Name};
use urf::packet::calls::Figures;
use urf::packet::double::example::{
    ax25_established, netrom_established, node_identity, rose_established,
};
use urf::packet::double::{Double, Recorder, serve_at};
use urf::station::wire::Identity;

use super::*;

const WAIT: Duration = Duration::from_secs(10);

fn id(text: &str) -> station::Id {
    text.parse().unwrap()
}

fn vhf() -> port::Name {
    "vhf".parse().unwrap()
}

fn w1aw() -> Called {
    Called::Ax25 { port: Some(vhf()), dst: id("W1AW-5"), via: vec![id("N0CALL")] }
}

async fn placed(double: Double, called: Called) -> Call {
    let server = serve_at(double).await;
    Call::place(Asked { server, from: id("KZ2X-7"), called })
}

async fn next(call: &mut Call) -> Event {
    let event = async {
        loop {
            match call.event().await.expect("the call ended without a word") {
                Event::Counted { .. } => {}
                event => return event,
            }
        }
    };
    tokio::time::timeout(WAIT, event).await.expect("an event in time")
}

async fn until(what: impl Fn() -> bool) {
    let met = async {
        while !what() {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(WAIT, met).await.expect("met in time");
}

async fn connected() -> (Call, Recorder) {
    let (double, recorder) = Double::recording();
    recorder.circuits_as(Some(ax25_established()));
    let mut call = placed(double, w1aw()).await;
    assert_eq!(next(&mut call).await, Event::Connected { port: vhf(), over: Protocol::Ax25 });
    (call, recorder)
}

#[tokio::test]
async fn an_ax25_call_is_placed_from_an_endpoint_that_only_calls_and_carries_text_both_ways() {
    let (mut call, recorder) = connected().await;
    let name = Name::calls_only(id("KZ2X-7"), vec![vhf()]);
    let dial = ax25::wire::Dial {
        destination: id("W1AW-5"),
        ssid: None,
        via: Path::new(vec![id("N0CALL")]).unwrap(),
        port: Some(vhf()),
        mode: None,
        options: Settings::stream(),
        behalf: None,
    };
    assert_eq!(
        ax25_call(id("KZ2X-7"), id("W1AW-5"), dial.via.clone(), Some(vhf())),
        (name, dial.clone())
    );
    assert_eq!(recorder.connects()[0].dial, Some(dial.into()));

    assert!(call.outgoing().send(Bytes::from_static(b"lm\r")).await);
    until(|| recorder.written(0) == ["lm\r"]).await;
    recorder.send_on(0, Bytes::from_static(b"No messages\r"));
    let octets = Bytes::from_static(b"No messages\r");
    assert_eq!(next(&mut call).await, Event::Text { octets });
}

#[tokio::test]
async fn what_was_sent_before_a_disconnect_is_written_first_and_the_call_ends_normally() {
    let (mut call, recorder) = connected().await;
    let outgoing = call.outgoing();
    assert!(outgoing.send(Bytes::from_static(b"/ex\r")).await);
    outgoing.disconnect().await;
    let ended = Event::Ended { normal: true, why: "disconnected".to_owned() };
    assert_eq!(next(&mut call).await, ended);
    assert_eq!(recorder.written(0), ["/ex\r"]);
    assert_eq!(recorder.disconnects(0), 1);
    assert_eq!(call.event().await, None);
}

#[tokio::test]
async fn a_call_that_was_lost_did_not_end_normally() {
    let (mut call, recorder) = connected().await;
    recorder.ends(0, Cause::Protocol(Ended::TimedOut));
    let ended = Event::Ended { normal: false, why: "timed out".to_owned() };
    assert_eq!(next(&mut call).await, ended);
}

#[tokio::test]
async fn a_call_is_aborted() {
    let (call, recorder) = connected().await;
    call.abort();
    until(|| recorder.aborts(0) == 1).await;
}

#[tokio::test]
async fn a_refused_call_says_why() {
    let (double, recorder) = Double::recording();
    recorder.circuits_as(None);
    let mut call = placed(double, w1aw()).await;
    assert_eq!(next(&mut call).await, Event::NotConnected { why: "busy".to_owned() });
    assert_eq!(call.event().await, None);
}

#[tokio::test]
async fn a_netrom_call_moves_to_another_port() {
    let (double, recorder) = Double::recording();
    recorder.identity_as(node_identity());
    recorder.netrom_circuits_as(Some(netrom_established()));
    let mut call = placed(double, Called::Netrom { dst: "N0CALL".parse().unwrap() }).await;
    assert_eq!(next(&mut call).await, Event::Connected { port: vhf(), over: Protocol::Netrom });
    let mut through = netrom_established().through;
    through.link.port = "udp0".parse().unwrap();
    recorder.netrom_goes_through(0, through);
    assert_eq!(next(&mut call).await, Event::Through { port: "udp0".parse().unwrap() });
}

#[tokio::test]
async fn a_rose_call_names_the_address_and_the_station() {
    let (double, recorder) = Double::recording();
    let node = x25::Node {
        ax25: id("KZ2X"),
        address: "2403110100".parse().unwrap(),
        coverage: Vec::new(),
        far_ends: x25::FarEnds::default(),
    };
    recorder.identity_as(Identity { rose: Some(node), ..Identity::default() });
    recorder.rose_circuits_as(Some(rose_established()));
    let dst = "2403110200".parse().unwrap();
    let mut call = placed(double, Called::Rose { dst, called: Some(id("N7LEM")) }).await;
    assert_eq!(next(&mut call).await, Event::Connected { port: vhf(), over: Protocol::Rose });
    let dial = x25::Dial {
        destination: dst,
        called: Some(id("N7LEM")),
        via: x25::Digipeaters::DIRECT,
        user_data: x25::UserData::default(),
        options: Settings::stream(),
    };
    assert_eq!(recorder.rose_connects()[0].dial, Some(dial.into()));
}

#[test]
fn the_octets_sent_are_those_of_the_writes_that_have_left() {
    let figures = |packets_sent, unsent| Figures {
        packets_sent,
        unsent,
        bytes_sent: 15,
        bytes_received: 310,
        retransmissions: 2,
        ..Figures::default()
    };
    let counts = |sent| Counts { sent, received: 310, resent: 2 };
    let mut sent = Sent::default();
    sent.wrote(3);
    sent.wrote(10);
    sent.wrote(2);
    assert_eq!(sent.count(&figures(2, 2)), counts(0));
    assert_eq!(sent.count(&figures(3, 2)), counts(3));
    assert_eq!(sent.count(&figures(3, 1)), counts(13));
    assert_eq!(sent.count(&figures(3, 0)), counts(15));
}

#[tokio::test]
async fn the_counts_are_those_of_what_the_call_wrote_and_packetd_sent() {
    let (double, recorder) = Double::recording();
    recorder.circuits_as(Some(ax25_established()));
    recorder.figures_as(Some(Figures {
        packets_sent: 2,
        bytes_sent: 13,
        bytes_received: 310,
        retransmissions: 2,
        unsent: 1,
        ..Figures::default()
    }));
    let mut call = placed(double, w1aw()).await;
    let outgoing = call.outgoing();
    assert!(outgoing.send(Bytes::from_static(b"lm\r")).await);
    assert!(outgoing.send(Bytes::from_static(b"read 1182\r")).await);
    let counts = async {
        loop {
            if let Some(Event::Counted { counts }) = call.event().await
                && counts.sent > 0
            {
                return counts;
            }
        }
    };
    let counts = tokio::time::timeout(WAIT, counts).await.unwrap();
    assert_eq!(counts, Counts { sent: 3, received: 310, resent: 2 });
}

#[test]
fn an_end_either_station_asked_for_is_normal_and_any_other_is_not() {
    let ax25 = |ended| ended_normally::<Ax25>(&Closed::Ended(Cause::Protocol(ended)));
    assert!(ax25(Ended::Disconnected));
    assert!(ax25(Ended::ShutdownUnacknowledged));
    assert!(!ax25(Ended::TimedOut));
    assert!(!ax25(Ended::FrameReject));
    let local = |why| ended_normally::<Ax25>(&Closed::Ended(Cause::Local(why)));
    assert!(local(Local::Aborted));
    assert!(!local(Local::PortDown));
    let rose = |cause| {
        let cause = x25::Cause { cause, diagnostic: 0 };
        let cleared = x25::Cleared { cause, local: false, failed_at: None };
        ended_normally::<Rose>(&Closed::Ended(Cause::Protocol(cleared)))
    };
    assert!(rose(0));
    assert!(!rose(9));
}
