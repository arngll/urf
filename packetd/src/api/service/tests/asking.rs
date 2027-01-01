// SPDX-License-Identifier: ISC

use std::pin::pin;
use std::time::Instant;

use super::*;

fn test_of(call: &str, info: &'static [u8]) -> ax25::wire::Test {
    ax25::wire::Test {
        port: "vhf".parse::<port::Name>().unwrap(),
        source: id("KZ2X-7"),
        destination: id(call),
        via: Via::DIRECT,
        info: Bytes::from_static(info),
        mode: None,
    }
}

fn answer_from(call: &str, info: &'static [u8]) -> Frame {
    Frame::response_u(id("KZ2X-7"), id(call), Unnumbered::Test, Final::Final)
        .with_info(Bytes::from_static(info))
}

fn query_of(call: &str) -> ax25::wire::Query {
    ax25::wire::Query {
        port: "vhf".parse::<port::Name>().unwrap(),
        source: id("KZ2X-7"),
        destination: id(call),
        via: Via::DIRECT,
        mode: None,
    }
}

const FIGURES: [u8; 3] = [0x86, 0xA8, 0x22];
const LINBPQS: [u8; 3] = [0x22, 0xAC, 0x86];

fn functions_of(xid: &Frame) -> [u8; 3] {
    let info = xid.info();
    assert_eq!(info[..10], [0x82, 0x80, 0x00, 0x1B, 0x02, 0x02, 0x21, 0x00, 0x03, 0x03]);
    info[10..13].try_into().unwrap()
}

fn xid_from(call: &str, info: &'static [u8]) -> Frame {
    Frame::response_u(id("KZ2X-7"), id(call), Unnumbered::Xid, Final::Final)
        .with_info(Bytes::from_static(info))
}

impl Station {
    async fn queries(
        &self,
        client: &Client,
        query: ax25::wire::Query,
    ) -> Result<ax25::wire::Queried, Status> {
        let request = from(client, query.into());
        let reply = ax25_server::Ax25::query(&self.service, request).await?;
        Ok(reply.into_inner().try_into().unwrap())
    }

    async fn tests(
        &self,
        client: &Client,
        test: ax25::wire::Test,
    ) -> Result<ax25::wire::Tested, Status> {
        let request = from(client, test.into());
        let reply = ax25_server::Ax25::test(&self.service, request).await?;
        Ok(reply.into_inner().try_into().unwrap())
    }

    async fn holding_kz2x_7(&self) -> Client {
        let client = self.registered().await;
        self.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
        client
    }
}

#[tokio::test]
async fn a_test_goes_out_polled_and_returns_what_the_answer_brought_and_how_it_was_heard() {
    let station = station();
    let client = station.holding_kz2x_7().await;
    let before = Instant::now();
    let mut asked = pin!(station.tests(&client, test_of("W1AW", b"1 loop")));
    assert!(asked.as_mut().now_or_never().is_none());
    let sent = [
        0xAE, 0x62, 0x82, 0xAE, 0x40, 0x40, 0xE0, 0x96, 0xB4, 0x64, 0xB0, 0x40, 0x40, 0x6F, 0xF3,
        b'1', b' ', b'l', b'o', b'o', b'p',
    ];
    assert_eq!(station.on_the_air().await.frame, sent[..]);

    let answer = answer_from("W1AW", b"1 loop").encode();
    let at = before + Duration::from_secs(60);
    station.switch.route_frame_at(VHF, &answer, Some(packets::reception()), at);
    let tested = asked.await.unwrap();
    assert_eq!(tested.info, Bytes::from_static(b"1 loop"));
    assert_eq!(tested.reception, Some(packets::reception()));
    let most = Duration::from_secs(60);
    assert!((most - SOON..=most).contains(&tested.elapsed), "{:?}", tested.elapsed);
    assert!(station.vhf.is_empty(), "the answer is not answered");
    assert!(station.switch.answers().is_empty());
}

#[tokio::test]
async fn a_test_through_a_digipeater_is_answered_once_the_digipeater_has_repeated_the_answer() {
    let station = station();
    let client = station.holding_kz2x_7().await;
    let via = ax25::wire::Path::new(vec![id("K1ABC")]).unwrap();
    let test = ax25::wire::Test { via, ..test_of("W1AW", b"") };
    let mut asked = pin!(station.tests(&client, test));
    assert!(asked.as_mut().now_or_never().is_none());
    let sent = [
        0xAE, 0x62, 0x82, 0xAE, 0x40, 0x40, 0xE0, 0x96, 0xB4, 0x64, 0xB0, 0x40, 0x40, 0x6E, 0x96,
        0x62, 0x82, 0x84, 0x86, 0x40, 0x61, 0xF3,
    ];
    assert_eq!(station.on_the_air().await.frame, sent[..]);

    let mut answer = answer_from("W1AW", b"");
    answer.along(&[(id("K1ABC"), false)]);
    station.hears(&answer);
    assert!(asked.as_mut().now_or_never().is_none());
    answer.along(&[(id("K1ABC"), true)]);
    station.hears(&answer);
    assert_eq!(asked.await.unwrap().info, Bytes::new());
}

#[tokio::test]
async fn an_answer_that_brings_nothing_back_is_still_an_answer() {
    let station = station();
    let client = station.holding_kz2x_7().await;
    let mut asked = pin!(station.tests(&client, test_of("W1AW", b"1 loop")));
    assert!(asked.as_mut().now_or_never().is_none());
    station.hears(&answer_from("W1AW", b""));
    assert_eq!(asked.await.unwrap().info, Bytes::new());
}

#[tokio::test]
async fn the_answer_of_another_station_or_on_another_port_is_not_the_tests() {
    let station = station();
    let client = station.holding_kz2x_7().await;
    let mut asked = pin!(station.tests(&client, test_of("W1AW", b"1")));
    assert!(asked.as_mut().now_or_never().is_none());
    station.hears(&answer_from("N7LEM", b"1"));
    station.switch.route_frame(UHF, &answer_from("W1AW", b"1").encode());
    assert!(asked.as_mut().now_or_never().is_none());
    station.hears(&answer_from("W1AW", b"1"));
    assert_eq!(asked.await.unwrap().info, Bytes::from_static(b"1"));
}

#[tokio::test]
async fn a_second_test_is_refused_while_the_first_waits_and_goes_once_it_is_given_up() {
    let station = station();
    let client = station.holding_kz2x_7().await;
    {
        let mut asked = pin!(station.tests(&client, test_of("W1AW", b"1")));
        assert!(asked.as_mut().now_or_never().is_none());
        let refused = station.tests(&client, test_of("W1AW", b"2")).await.unwrap_err();
        let why = "an answer from that station is already waited for";
        assert_eq!((reason(&refused), refused.message()), (ErrorReason::InUse, why));
        let mut another = pin!(station.tests(&client, test_of("N7LEM", b"1")));
        assert!(another.as_mut().now_or_never().is_none());
    }
    assert!(station.switch.answers().is_empty());
    assert!(station.tests(&client, test_of("W1AW", b"3")).now_or_never().is_none());
}

#[tokio::test]
async fn a_test_ends_with_its_clients_registration() {
    let station = station();
    let client = station.holding_kz2x_7().await;
    let mut asked = pin!(station.tests(&client, test_of("W1AW", b"1")));
    assert!(asked.as_mut().now_or_never().is_none());
    station.leaves(&client);
    let refused = tokio::time::timeout(SOON, asked).await.unwrap().unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NotRegistered);
    assert!(station.switch.answers().is_empty());
}

#[tokio::test]
async fn a_test_the_station_cannot_send_is_refused_and_nothing_goes_out() {
    let station = station();
    let client = station.holding_kz2x_7().await;
    let plain = || test_of("W1AW", b"1");
    let hf = "hf".parse::<port::Name>().unwrap();
    let il2p = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
    for (test, why, said) in [
        (
            ax25::wire::Test { port: hf, ..plain() },
            ErrorReason::NoSuchPort,
            "port: there is no port hf",
        ),
        (
            ax25::wire::Test { mode: Some(il2p), ..plain() },
            ErrorReason::ModeNotOffered,
            "mode: the port does not offer it",
        ),
        (
            ax25::wire::Test { info: Bytes::from(vec![0; 257]), ..plain() },
            ErrorReason::TooLong,
            "info: 257 bytes is more than the 256 of a frame on vhf",
        ),
        (
            ax25::wire::Test { source: id("KZ2X-8"), ..plain() },
            ErrorReason::SourceNotBound,
            "no endpoint of the client's is the frame's source or has repeated it",
        ),
    ] {
        let refused = station.tests(&client, test).await.unwrap_err();
        assert_eq!((reason(&refused), refused.message()), (why, said));
    }
    assert!(station.vhf.is_empty());
    assert!(station.switch.answers().is_empty());
}

#[tokio::test]
async fn a_query_asks_with_an_xid_and_returns_what_the_station_names_and_no_more() {
    let station = station();
    let client = station.holding_kz2x_7().await;
    let mut asked = pin!(station.queries(&client, query_of("W1AW")));
    assert!(asked.as_mut().now_or_never().is_none());
    let leaving = station.on_the_air().await;
    let addressed =
        [0xAE, 0x62, 0x82, 0xAE, 0x40, 0x40, 0xE0, 0x96, 0xB4, 0x64, 0xB0, 0x40, 0x40, 0x6F, 0xBF];
    assert_eq!(leaving.frame[..15], addressed);
    assert_eq!(functions_of(&Frame::parse(&leaving).unwrap()), FIGURES);

    let answer = xid_from(
        "W1AW",
        &[
            0x82, 0x80, 0x00, 0x0C, 0x03, 0x03, 0x82, 0xA4, 0x42, 0x06, 0x02, 0x08, 0x00, 0x08,
            0x01, 0x04,
        ],
    );
    let heard = Some(packets::reception());
    station.switch.route_frame_at(VHF, &answer.encode(), heard, Instant::now());
    let queried = asked.await.unwrap();
    assert_eq!(
        v1::ax25::QueryReply { elapsed: None, ..queried.into() },
        v1::ax25::QueryReply {
            answer: Some(v1::ax25::query_reply::Answer::Named(v1::ax25::Parameters {
                functions: Some(v1::ax25::Functions {
                    reject: true,
                    selective_reject: false,
                    multiframe_selective_reject: false,
                    modulo_8: true,
                    modulo_128: false,
                    segmenter: true,
                }),
                receive_info: Some(256),
                receive_window: Some(4),
                t1: None,
                n2: None,
                compression: false,
            })),
            reception: heard.map(Into::into),
            elapsed: None,
        }
    );
    assert!(station.vhf.is_empty(), "the answer is not answered");
    assert!(station.switch.has_no_links());
    assert!(station.switch.answers().is_empty());
}

#[tokio::test]
async fn a_query_says_what_a_station_refused_it_with_or_that_its_answer_is_unreadable() {
    use ax25::wire::{Refusal, XidAnswer};
    let station = station();
    let client = station.holding_kz2x_7().await;
    let unreadable = Bytes::from_static(b"?!");
    for (answer, said) in [
        (response_from_w1aw(Unnumbered::Dm), XidAnswer::Refused(Refusal::DisconnectedMode)),
        (xid_from("W1AW", b"?!"), XidAnswer::Unreadable(unreadable)),
    ] {
        let mut asked = pin!(station.queries(&client, query_of("W1AW")));
        assert!(asked.as_mut().now_or_never().is_none());
        station.hears(&answer);
        assert_eq!(asked.await.unwrap().answer, said);
        station.on_the_air().await;
        assert!(station.vhf.is_empty());
    }
    assert!(station.switch.has_no_links());
}

fn response_from_w1aw(kind: Unnumbered) -> Frame {
    Frame::response_u(id("KZ2X-7"), id("W1AW"), kind, Final::Final)
}

#[tokio::test]
async fn a_station_that_rejects_the_query_is_asked_once_more_in_linbpqs_order() {
    use ax25::wire::{Refusal, XidAnswer};
    let station = station();
    let client = station.holding_kz2x_7().await;
    let mut asked = pin!(station.queries(&client, query_of("W1AW")));
    assert!(asked.as_mut().now_or_never().is_none());
    let sent = Frame::parse(&station.on_the_air().await).unwrap();
    assert_eq!(functions_of(&sent), FIGURES);
    station.hears(&response_from_w1aw(Unnumbered::Frmr));
    assert!(asked.as_mut().now_or_never().is_none());
    let sent = Frame::parse(&station.on_the_air().await).unwrap();
    assert_eq!(functions_of(&sent), LINBPQS);
    station.hears(&response_from_w1aw(Unnumbered::Frmr));
    assert_eq!(asked.await.unwrap().answer, XidAnswer::Refused(Refusal::FrameReject));
    assert!(station.vhf.is_empty());
}

#[tokio::test]
async fn a_query_is_refused_where_there_is_a_link_or_another_question_waits() {
    let station = station();
    let client = station.holding_kz2x_7().await;
    let linked = LinkKey::between(VHF, "N7LEM", "KZ2X-7");
    let (link_tx, link_rx) = crossbeam_channel::unbounded();
    station.switch.insert_link(linked, switch::LinkEntry::fed_by(link_tx));
    let refused = station.queries(&client, query_of("N7LEM")).await.unwrap_err();
    let why = "there is a link with that station, or a call that is making one";
    assert_eq!((reason(&refused), refused.message()), (ErrorReason::NotLive, why));

    let mut testing = pin!(station.tests(&client, test_of("W1AW", b"1")));
    assert!(testing.as_mut().now_or_never().is_none());
    station.on_the_air().await;
    let refused = station.queries(&client, query_of("W1AW")).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::InUse);
    assert!(station.vhf.is_empty());
    assert!(link_rx.is_empty());
}

#[tokio::test]
async fn a_call_placed_while_a_query_waits_ends_the_query_and_gets_the_answer() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut asked = pin!(station.queries(&client, query_of("W1AW")));
    assert!(asked.as_mut().now_or_never().is_none());
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Xid));

    let dial = ax25::wire::Dial { options: Settings::new(vec![]).unwrap(), ..to_w1aw() };
    let _call = station.connect_ax25(&client, &bound.endpoint, dial).await.unwrap();
    assert_eq!(reason(&asked.await.unwrap_err()), ErrorReason::NotLive);
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Xid));
    station.hears(&xid_from("W1AW", &[0x82, 0x80, 0x00, 0x05, 0x03, 0x03, 0x82, 0xA4, 0x02]));
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
}

#[tokio::test]
async fn a_query_given_up_leaves_no_wait_behind() {
    let station = station();
    let client = station.holding_kz2x_7().await;
    assert!(station.queries(&client, query_of("W1AW")).now_or_never().is_none());
    assert!(station.switch.answers().is_empty());
}
