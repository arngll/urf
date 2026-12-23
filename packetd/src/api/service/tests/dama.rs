// SPDX-License-Identifier: ISC

use urf_protocol::ax25::{PollFinal, Seq, SupervisoryKind};

use super::*;

fn dama_slave() -> Station {
    station_over(None, false, port::Mac::with_dama_slave)
}

/// A master's SABM to us, which is a poll.
fn master_sabm(from: &str) -> Bytes {
    urf::codec::ax25::Frame::command_u(id("NJ7P"), id(from), Unnumbered::Sabm, Poll::Poll)
        .as_dama_master()
        .encode()
}

/// A master's poll: an RR command with P set, acknowledging `nr`.
fn master_poll(from: &str, nr: u8) -> Bytes {
    urf::codec::ax25::Frame::command_s(
        id("NJ7P"),
        id(from),
        SupervisoryKind::Rr,
        Seq::new(nr, Modulus::Mod8).unwrap(),
        Poll::Poll,
    )
    .as_dama_master()
    .encode()
}

/// A master's I-frame, which asks for nothing: the turn is not
/// given until it polls.
fn master_data(from: &str, ns: u8, text: &[u8]) -> Bytes {
    urf::codec::ax25::Frame::command_i(
        id("NJ7P"),
        id(from),
        Seq::new(ns, Modulus::Mod8).unwrap(),
        Seq::new(0, Modulus::Mod8).unwrap(),
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::copy_from_slice(text),
    )
    .as_dama_master()
    .encode()
}

impl Station {
    async fn sends_to(&self) -> (station::Id, ControlField) {
        let frame = Frame::parse(&self.on_the_air().await).unwrap();
        (*frame.dst_id(), frame.control())
    }

    async fn answers_master(
        &self,
        client: &Client,
        master: &str,
        events: &mut Events<v1::ax25::ListenEvent>,
    ) {
        self.hears_raw(&master_sabm(master));
        let ring: Ring<Ax25> = rung(events).await;
        connected(self.answer_ax25(client, &ring.ringing).await.unwrap());
        let ua = ControlField::U {
            kind: UnnumberedKind::Ua,
            poll_final: PollFinal::Final(Final::Final),
        };
        assert_eq!(self.sends_to().await, (id(master), ua));
    }

    fn hears_raw(&self, frame: &Bytes) {
        self.switch.route_frame(VHF, frame);
    }

    async fn says_nothing_unpolled(&self) {
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(self.vhf.is_empty());
    }
}

fn rr(nr: u8, last: Final) -> ControlField {
    ControlField::S {
        kind: SupervisoryKind::Rr,
        nr: Seq::new(nr, Modulus::Mod8).unwrap(),
        poll_final: PollFinal::Final(last),
    }
}

#[tokio::test]
async fn a_dama_slave_port_answers_a_master_only_in_the_turn_it_is_given() {
    let station = dama_slave();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("NJ7P")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    station.answers_master(&client, "N7LEM", &mut events).await;
    station.hears_raw(&master_data("N7LEM", 0, b"held"));
    station.says_nothing_unpolled().await;
    station.hears_raw(&master_poll("N7LEM", 0));
    assert_eq!(station.sends_to().await, (id("N7LEM"), rr(1, Final::Final)));
}

#[tokio::test]
async fn a_poll_on_one_link_gives_the_turn_to_every_link_of_the_port() {
    let station = dama_slave();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("NJ7P")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    for master in ["N7LEM", "VK3XX"] {
        station.answers_master(&client, master, &mut events).await;
    }
    station.hears_raw(&master_data("VK3XX", 0, b"held"));
    station.says_nothing_unpolled().await;
    station.hears_raw(&master_poll("N7LEM", 0));
    let mut answered = vec![station.sends_to().await, station.sends_to().await];
    answered.sort_by_key(|(to, _)| *to);
    let expected = [(id("N7LEM"), rr(0, Final::Final)), (id("VK3XX"), rr(1, Final::NotFinal))];
    assert_eq!(answered, expected);
}
