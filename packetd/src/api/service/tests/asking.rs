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

impl Station {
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
