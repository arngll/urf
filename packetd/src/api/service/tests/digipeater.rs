// SPDX-License-Identifier: ISC

use urf::station::wire::Neighbor;
use urf_protocol::ax25::Seq;

use super::neighbors::direct;
use super::*;

pub(super) fn digipeater(call: &str) -> Bind<Ax25> {
    Bind { name: ax25::wire::Name::digipeater(id(call), vec![]), backlog: None, answer_time: None }
}

pub(super) fn along(mut frame: Frame, path: &[(&str, bool)]) -> Frame {
    let hops: Vec<(station::Id, bool)> =
        path.iter().map(|&(call, repeated)| (id(call), repeated)).collect();
    frame.along(&hops);
    frame
}

fn path(calls: &[&str]) -> ax25::wire::Path {
    ax25::wire::Path::new(calls.iter().map(|call| id(call)).collect()).unwrap()
}

fn text(from: &str, to: &str, ns: u8, nr: u8, info: &'static [u8]) -> Frame {
    Frame::command_i(
        id(to),
        id(from),
        Seq::new(ns, Modulus::Mod8).unwrap(),
        Seq::new(nr, Modulus::Mod8).unwrap(),
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::from_static(info),
    )
}

pub(super) const USER_TO_SWITCH: &[(&str, bool)] =
    &[("NJ7P", false), ("2080", false), ("175520", false)];
pub(super) const SWITCH_TO_USER: &[(&str, bool)] =
    &[("175520", true), ("2080", true), ("NJ7P", true)];

impl Station {
    pub(super) async fn sent_frame(&self) -> Frame {
        Frame::parse(&self.on_the_air().await).unwrap()
    }

    pub(super) async fn rung_through(
        &self,
        client: &Client,
        path: &[(&str, bool)],
    ) -> (Events<v1::ax25::ListenEvent>, Ring<Ax25>) {
        let bound = self.bind_ax25(client, digipeater("NJ7P")).await.unwrap();
        let mut events = self.listen(client, &bound.endpoint).await.unwrap();
        self.hears(&along(sabm("W1AW", "VE7APU"), path));
        let ring = rung(&mut events).await;
        (events, ring)
    }
}

#[tokio::test]
async fn a_call_through_a_digipeater_rings_as_the_station_called_and_is_answered_by_the_marked_path()
 {
    let station = station();
    let client = station.registered().await;
    let (_events, ring) = station.rung_through(&client, USER_TO_SWITCH).await;
    let behind = path(&["175520", "2080"]);
    assert_eq!(ring.caller, ax25::wire::Caller { behind, ..caller("W1AW", "VE7APU") });
    assert!(station.vhf.is_empty(), "nothing is repeated or answered before the client answers");

    let circuit = connected(station.answer_ax25(&client, &ring.ringing).await.unwrap());
    let expected = ax25::wire::Established {
        remote: id("W1AW"),
        local: id("VE7APU"),
        ..over_afsk(ax25::wire::Version::V2_0)
    };
    assert_eq!(circuit.established, expected);
    let ua = Frame::response_u(id("W1AW"), id("VE7APU"), Unnumbered::Ua, Final::Final);
    assert_eq!(station.sent_frame().await, along(ua, SWITCH_TO_USER));

    let mut attached = station.attach_ax25(&client, &circuit.circuit).await.unwrap();
    attached.writes(packet(b"hello"));
    assert_eq!(
        station.sent_frame().await,
        along(text("VE7APU", "W1AW", 0, 0, b"hello"), SWITCH_TO_USER)
    );
    station.hears(&along(text("W1AW", "VE7APU", 0, 1, b"73"), USER_TO_SWITCH));
    assert_eq!(attached.reads().await, heard(b"73"));
}

#[tokio::test]
async fn a_digipeater_that_repeated_before_the_endpoints_address_is_the_way_back() {
    let station = station();
    let client = station.registered().await;
    let user_to_switch = [("W1XX", true), ("NJ7P", false), ("2080", false)];
    let (_events, ring) = station.rung_through(&client, &user_to_switch).await;
    let expected = ax25::wire::Caller {
        via: path(&["W1XX"]),
        behind: path(&["2080"]),
        ..caller("W1AW", "VE7APU")
    };
    assert_eq!(ring.caller, expected);

    connected(station.answer_ax25(&client, &ring.ringing).await.unwrap());
    let ua = Frame::response_u(id("W1AW"), id("VE7APU"), Unnumbered::Ua, Final::Final);
    let switch_to_user = [("2080", true), ("NJ7P", true), ("W1XX", false)];
    assert_eq!(station.sent_frame().await, along(ua, &switch_to_user));
}

#[tokio::test]
async fn a_call_through_a_digipeater_that_is_refused_is_answered_dm_by_the_marked_path() {
    let station = station();
    let client = station.registered().await;
    let (_events, ring) = station.rung_through(&client, USER_TO_SWITCH).await;

    assert_eq!(station.reject_ax25(&client, &ring.ringing).await.unwrap(), Found::Live);
    let dm = Frame::response_u(id("W1AW"), id("VE7APU"), Unnumbered::Dm, Final::Final);
    assert_eq!(station.sent_frame().await, along(dm, SWITCH_TO_USER));
}

#[tokio::test]
async fn an_answer_through_a_digipeater_under_a_pid_another_client_lists_at_its_address_is_refused()
{
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let (_events, ring) = station.rung_through(&one, USER_TO_SWITCH).await;
    station.bind_ax25(&two, listing("NJ7P", &[0xCC])).await.unwrap();

    let ip = ax25::wire::Setting::Pid(ax25::wire::ClientPid::IP);
    let refused = station.answer_ax25_with(&one, &ring.ringing, vec![ip]).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::InUse);
}

#[tokio::test]
async fn an_answer_through_a_digipeater_is_not_refused_for_a_pid_listed_at_the_station_called() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let (_events, ring) = station.rung_through(&one, USER_TO_SWITCH).await;
    station.bind_ax25(&two, listing("VE7APU", &[0xCC])).await.unwrap();

    let ip = ax25::wire::Setting::Pid(ax25::wire::ClientPid::IP);
    let answered = station.answer_ax25_with(&one, &ring.ringing, vec![ip]).await.unwrap();
    assert_eq!(connected(answered).established.effective.pid, 0xCC);
}

pub(super) fn for_w2vy() -> ax25::wire::Dial {
    let behalf = ax25::wire::Behalf { source: id("W2VY"), behind: vec![id("617385"), id("3020")] };
    ax25::wire::Dial {
        destination: id("N7LEM"),
        via: path(&["K1ABC"]),
        behalf: Some(behalf),
        ..to_w1aw()
    }
}

pub(super) const OUT_FOR_W2VY: &[(&str, bool)] =
    &[("617385", true), ("3020", true), ("NJ7P", true), ("K1ABC", false)];
pub(super) const BACK_TO_W2VY: &[(&str, bool)] =
    &[("K1ABC", true), ("NJ7P", false), ("3020", false), ("617385", false)];

#[tokio::test]
async fn a_call_placed_from_a_digipeater_goes_for_its_source_marked_and_carries_data_both_ways() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, digipeater("NJ7P")).await.unwrap();
    let mut events = station.connect_ax25(&client, &bound.endpoint, for_w2vy()).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    let sabm = Frame::command_u(id("N7LEM"), id("W2VY"), Unnumbered::Sabm, Poll::Poll);
    assert_eq!(station.sent_frame().await, along(sabm, OUT_FOR_W2VY));

    let ua = Frame::response_u(id("W2VY"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    station.hears(&along(ua, BACK_TO_W2VY));
    let circuit = connected::<Ax25>(outcome(&mut events).await);
    assert!(station.vhf.is_empty(), "the answer is not repeated");
    let expected = ax25::wire::Established {
        remote: id("N7LEM"),
        local: id("W2VY"),
        via: path(&["K1ABC"]),
        ..over_afsk(ax25::wire::Version::V2_0)
    };
    assert_eq!(circuit.established, expected);

    let mut attached = station.attach_ax25(&client, &circuit.circuit).await.unwrap();
    attached.writes(packet(b"hello"));
    assert_eq!(
        station.sent_frame().await,
        along(text("W2VY", "N7LEM", 0, 0, b"hello"), OUT_FOR_W2VY)
    );
    station.hears(&along(text("N7LEM", "W2VY", 0, 1, b"73"), BACK_TO_W2VY));
    assert_eq!(attached.reads().await, heard(b"73"));
    assert!(station.vhf.is_empty(), "nothing is repeated on the way");
}

#[tokio::test]
async fn a_second_call_for_the_same_source_and_destination_is_already_linked() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, digipeater("NJ7P")).await.unwrap();
    let _first = station.connect_ax25(&client, &bound.endpoint, for_w2vy()).await.unwrap();
    let mut second = station.connect_ax25(&client, &bound.endpoint, for_w2vy()).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut second).await;
    let failed = Outcome::<Ax25>::Failed(Cause::Local(Local::AlreadyLinked));
    assert_eq!(outcome(&mut second).await, failed);
}

pub(super) fn malformed(refused: &Status) -> (ErrorReason, &str) {
    (reason(refused), refused.message())
}

#[tokio::test]
async fn only_a_digipeater_places_a_call_for_another_station_and_it_names_one() {
    let station = station();
    let client = station.registered().await;
    let from_a_station = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let refused = station.connect_ax25(&client, &from_a_station.endpoint, for_w2vy()).await;
    assert_eq!(
        malformed(&refused.err().unwrap()),
        (ErrorReason::Malformed, "dial.source: the endpoint is not a digipeater")
    );

    let from_a_digipeater = station.bind_ax25(&client, digipeater("NJ7P")).await.unwrap();
    let refused = station.connect_ax25(&client, &from_a_digipeater.endpoint, to_w1aw()).await;
    assert_eq!(
        malformed(&refused.err().unwrap()),
        (
            ErrorReason::Malformed,
            "dial.source: a call from a digipeater endpoint names the station it is placed for"
        )
    );

    let with_ssid = ax25::wire::Dial { ssid: Some(id("W2VY-1").ssid()), ..for_w2vy() };
    let refused = station.connect_ax25(&client, &from_a_digipeater.endpoint, with_ssid).await;
    assert_eq!(
        malformed(&refused.err().unwrap()),
        (ErrorReason::Malformed, "dial.ssid: a call placed for another station names no SSID")
    );

    let under_pid = ax25::wire::Dial {
        options: Settings::new(vec![ax25::wire::Setting::Pid(ax25::wire::ClientPid::IP)]).unwrap(),
        ..for_w2vy()
    };
    let refused = station.connect_ax25(&client, &from_a_digipeater.endpoint, under_pid).await;
    assert_eq!(
        malformed(&refused.err().unwrap()),
        (ErrorReason::Malformed, "dial.options: a call placed for another station names no PID")
    );
}

#[tokio::test]
async fn a_call_for_another_station_goes_by_eight_digipeaters_at_most() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, digipeater("NJ7P")).await.unwrap();
    let mut dial = v1::ax25::Dial::from(for_w2vy());
    dial.via.extend(["V2", "V3", "V4", "V5", "V6"].map(|call| v1::ax25::Address::from(id(call))));
    let asked =
        v1::ax25::ConnectRequest { endpoint: Some(bound.endpoint.into()), dial: Some(dial) };
    let refused = ax25_server::Ax25::connect(&station.service, from(&client, asked)).await;
    assert_eq!(
        malformed(&refused.err().unwrap()),
        (
            ErrorReason::Malformed,
            "dial.behind: behind, the endpoint's address and via are 9 digipeaters, more than 8"
        )
    );
}

#[tokio::test]
async fn the_path_of_a_configured_neighbor_counts_toward_the_eight_digipeaters_of_a_call_for_a_station()
 {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, digipeater("NJ7P")).await.unwrap();
    let through_two = Neighbor { via: path(&["K1ABC", "K1XX"]), ..direct("N7LEM") };
    station.adds_neighbor(&client, through_two).await.unwrap();
    let passed = |behind: &[&str]| {
        let behind = behind.iter().map(|hop| id(hop)).collect();
        let behalf = Some(ax25::wire::Behalf { source: id("W2VY"), behind });
        ax25::wire::Dial { destination: id("N7LEM"), port: None, behalf, ..to_w1aw() }
    };

    let six = passed(&["V1", "V2", "V3", "V4", "V5", "V6"]);
    let mut events = station.connect_ax25(&client, &bound.endpoint, six).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    let failed = Outcome::<Ax25>::Failed(Cause::Local(Local::NoRoute));
    assert_eq!(outcome(&mut events).await, failed);
    assert!(station.vhf.is_empty(), "nothing is sent");

    let five = passed(&["V1", "V2", "V3", "V4", "V5"]);
    let _events = station.connect_ax25(&client, &bound.endpoint, five).await.unwrap();
    let sabm = Frame::command_u(id("N7LEM"), id("W2VY"), Unnumbered::Sabm, Poll::Poll);
    let eight = [
        ("V1", true),
        ("V2", true),
        ("V3", true),
        ("V4", true),
        ("V5", true),
        ("NJ7P", true),
        ("K1ABC", false),
        ("K1XX", false),
    ];
    assert_eq!(station.sent_frame().await, along(sabm, &eight));
}

fn wire_digipeater(
    ssid: Option<u32>,
    pids: Vec<u32>,
    peers: Vec<v1::ax25::Address>,
) -> v1::bind_request::Protocol {
    let name = v1::ax25::Name {
        station: Some(v1::ax25::Pattern { callsign: "NJ7P".to_owned(), ssid }),
        ports: vec![],
        pids,
        peers,
        digipeater: true,
        calls_only: false,
    };
    v1::bind_request::Protocol::Ax25(v1::ax25::Bind {
        name: Some(name),
        backlog: None,
        answer_time: None,
    })
}

#[tokio::test]
async fn a_digipeater_names_a_whole_address_and_lists_no_pids_or_peers() {
    let station = station();
    let client = station.registered().await;
    let refusals = [
        (
            wire_digipeater(None, vec![], vec![]),
            "ax25.name.station.ssid: a digipeater names a whole address",
        ),
        (
            wire_digipeater(Some(0), vec![0xCC], vec![]),
            "ax25.name.pids: a digipeater lists no PIDs",
        ),
        (
            wire_digipeater(Some(0), vec![], vec![id("W1AW").into()]),
            "ax25.name.peers: a digipeater names no peers",
        ),
    ];
    for (asked, why) in refusals {
        let refused = station.bind(&client, asked).await.err().unwrap();
        assert_eq!(malformed(&refused), (ErrorReason::Malformed, why));
    }
}

#[tokio::test]
async fn a_digipeater_is_one_clients_and_the_same_address_as_a_station_is_another_name() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    station.bind_ax25(&one, digipeater("KZ2X-7")).await.unwrap();
    let refused = station.bind_ax25(&two, digipeater("KZ2X-7")).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::InUse);
    station.bind_ax25(&two, ax25("KZ2X-7")).await.unwrap();
}

#[tokio::test]
async fn a_station_and_a_digipeater_at_one_address_ring_for_calls_to_it_and_through_it() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let at = station.bind_ax25(&one, ax25("KZ2X-7")).await.unwrap();
    let mut called = station.listen(&one, &at.endpoint).await.unwrap();
    let through = station.bind_ax25(&two, digipeater("KZ2X-7")).await.unwrap();
    let mut passed = station.listen(&two, &through.endpoint).await.unwrap();

    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut called).await;
    assert_eq!(ring.caller, caller("N7LEM", "KZ2X-7"));

    station.hears(&along(sabm("N7LEM", "VE7APU"), &[("KZ2X-7", false)]));
    let ring: Ring<Ax25> = rung(&mut passed).await;
    assert_eq!(ring.caller, caller("N7LEM", "VE7APU"));
    assert!(station.vhf.is_empty());
}

#[tokio::test]
async fn a_caller_that_gives_up_through_a_digipeater_has_abandoned_its_call() {
    let station = station();
    let client = station.registered().await;
    let (mut events, ring) = station.rung_through(&client, USER_TO_SWITCH).await;

    station.hears(&along(disc("W1AW", "VE7APU"), USER_TO_SWITCH));
    let gave_up = Cause::Protocol(ax25::wire::Ended::Disconnected);
    assert_eq!(next(&mut events).await, ListenEvent::<Ax25>::Abandoned(ring.ringing, gave_up));
    let dm = Frame::response_u(id("W1AW"), id("VE7APU"), Unnumbered::Dm, Final::Final);
    assert_eq!(station.sent_frame().await, along(dm, SWITCH_TO_USER));
}
