// SPDX-License-Identifier: ISC

use urf_protocol::ax25::Seq;

use super::digipeater::{
    BACK_TO_W2VY, OUT_FOR_W2VY, SWITCH_TO_USER, USER_TO_SWITCH, along, digipeater, for_w2vy,
    malformed,
};
use super::*;

const EVERY_PID: ax25::wire::Setting = ax25::wire::Setting::EveryPid(true);

fn frame(from: &str, to: &str, (ns, nr): (u8, u8), pid: u8, info: &'static [u8]) -> Frame {
    Frame::command_i(
        id(to),
        id(from),
        Seq::new(ns, Modulus::Mod8).unwrap(),
        Seq::new(nr, Modulus::Mod8).unwrap(),
        Poll::NoPoll,
        Pid::from(pid),
        Bytes::from_static(info),
    )
}

fn under(pid: u8, data: &'static [u8]) -> ax25::wire::Under {
    ax25::wire::Under { pid, data: Bytes::from_static(data) }
}

fn writes(pid: u8, data: &'static [u8]) -> calls::AttachRequest<Ax25> {
    calls::AttachRequest::Under(under(pid, data))
}

fn reads(pid: u8, data: &'static [u8]) -> calls::AttachEvent<Ax25> {
    calls::AttachEvent::Under(under(pid, data))
}

fn with(option: ax25::wire::Setting, dial: ax25::wire::Dial) -> ax25::wire::Dial {
    let options = dial.options.iter().cloned().chain([option]).collect();
    ax25::wire::Dial { options: Settings::new(options).unwrap(), ..dial }
}

impl Station {
    async fn answered_with_every_pid(
        &self,
        client: &Client,
    ) -> Attached<Ax25, v1::ax25::AttachRequest> {
        let (_endpoint, _events, ringing) = self.ringing(client).await;
        let answered = self.answer_ax25_with(client, &ringing, vec![EVERY_PID]).await.unwrap();
        let circuit = connected(answered);
        assert_eq!(circuit.established, over_afsk(ax25::wire::Version::V2_0));
        assert_eq!(self.sends().await, (id("N7LEM"), UnnumberedKind::Ua));
        self.attach_ax25(client, &circuit.circuit).await.unwrap()
    }
}

#[tokio::test]
async fn a_call_answered_with_every_pid_carries_frames_of_any_pid_both_ways() {
    let station = station();
    let client = station.registered().await;
    let mut attached = station.answered_with_every_pid(&client).await;
    station.hears(&frame("N7LEM", "KZ2X-7", (0, 0), 0xCC, b"ip"));
    station.hears(&frame("N7LEM", "KZ2X-7", (1, 0), 0xF0, b"hello"));
    assert_eq!(attached.reads().await, reads(0xCC, b"ip"));
    assert_eq!(attached.reads().await, reads(0xF0, b"hello"));

    attached.writes(writes(0xCC, b"ip back"));
    let sent = station.sent_frame().await;
    assert_eq!(sent, frame("KZ2X-7", "N7LEM", (0, 2), 0xCC, b"ip back"));
    attached.writes(packet(b"73"));
    let sent = station.sent_frame().await;
    assert_eq!(sent, frame("KZ2X-7", "N7LEM", (1, 2), 0xF0, b"73"));
}

#[tokio::test]
async fn a_frame_under_a_pid_another_endpoint_lists_rings_there_and_none_is_written_under_it() {
    let station = station();
    let (one, two) = (station.registered().await, station.registered().await);
    let ip = station.bind_ax25(&two, listing("KZ2X-7", &[0xCC])).await.unwrap();
    let mut events = station.listen(&two, &ip.endpoint).await.unwrap();
    let mut attached = station.answered_with_every_pid(&one).await;
    station.hears(&frame("N7LEM", "KZ2X-7", (0, 0), 0xCC, b"ip"));
    station.hears(&frame("N7LEM", "KZ2X-7", (1, 0), 0xCD, b"arp"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    assert_eq!(ring.caller.pid, ax25::wire::ClientPid::IP);
    assert_eq!(attached.reads().await, reads(0xCD, b"arp"));

    attached.writes(writes(0xCC, b"ip"));
    assert_eq!(attached.over().await, Some(ErrorReason::InUse));
}

#[tokio::test]
async fn a_call_placed_with_every_pid_carries_frames_of_any_pid_both_ways() {
    let station = station();
    let client = station.registered().await;
    let dial = with(EVERY_PID, to_w1aw());
    let mut events = station.dial_ax25(&client, "KZ2X-7", dial).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&Frame::response_u(id("KZ2X-7"), id("W1AW"), Unnumbered::Ua, Final::Final));
    let circuit = connected(outcome::<Ax25, _>(&mut events).await);
    assert_eq!(circuit.established.effective.pid, 0xF0);

    let mut attached = station.attach_ax25(&client, &circuit.circuit).await.unwrap();
    attached.writes(writes(0xCC, b"ip"));
    assert_eq!(station.sent_frame().await, frame("KZ2X-7", "W1AW", (0, 0), 0xCC, b"ip"));
    station.hears(&frame("W1AW", "KZ2X-7", (0, 1), 0xCC, b"ip back"));
    assert_eq!(attached.reads().await, reads(0xCC, b"ip back"));
}

#[tokio::test]
async fn an_endpoint_that_lists_pids_has_no_circuit_of_every_pid() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, listing("KZ2X-7", &[0xCC])).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    let dial = with(EVERY_PID, to_w1aw());
    let refused = station.connect_ax25(&client, &bound.endpoint, dial).await.err().unwrap();
    let why = "dial.options: each circuit of an endpoint that lists PIDs is under one of them";
    assert_eq!(malformed(&refused), (ErrorReason::Malformed, why));

    let (_attachment, session) = session::attach();
    let ringing = riding_under(session, ax25::wire::ClientPid::IP);
    assert!(station.switch.listeners().offer(ringing).is_ok());
    let ring: Ring<Ax25> = rung(&mut events).await;
    let answered = station.answer_ax25_with(&client, &ring.ringing, vec![EVERY_PID]).await;
    let why = "options: each circuit of an endpoint that lists PIDs is under one of them";
    assert_eq!(malformed(&answered.unwrap_err()), (ErrorReason::Malformed, why));
}

#[tokio::test]
async fn a_call_through_a_digipeater_answered_with_every_pid_carries_the_providers_too() {
    let station = station();
    let client = station.registered().await;
    let (_events, ring) = station.rung_through(&client, USER_TO_SWITCH).await;
    let answered = station.answer_ax25_with(&client, &ring.ringing, vec![EVERY_PID]).await;
    let circuit = connected(answered.unwrap());
    let ua = Frame::response_u(id("W1AW"), id("VE7APU"), Unnumbered::Ua, Final::Final);
    assert_eq!(station.sent_frame().await, along(ua, SWITCH_TO_USER));

    let mut attached = station.attach_ax25(&client, &circuit.circuit).await.unwrap();
    station.hears(&along(frame("W1AW", "VE7APU", (0, 0), 0xCF, b"nodes"), USER_TO_SWITCH));
    assert_eq!(attached.reads().await, reads(0xCF, b"nodes"));
    attached.writes(writes(0xCF, b"nodes back"));
    assert_eq!(
        station.sent_frame().await,
        along(frame("VE7APU", "W1AW", (0, 1), 0xCF, b"nodes back"), SWITCH_TO_USER)
    );
    attached.writes(writes(0x08, b"segment"));
    assert_eq!(attached.over().await, Some(ErrorReason::Malformed));
}

#[tokio::test]
async fn a_call_placed_from_a_digipeater_with_every_pid_carries_the_providers_too() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, digipeater("NJ7P")).await.unwrap();
    let dial = with(EVERY_PID, for_w2vy());
    let mut events = station.connect_ax25(&client, &bound.endpoint, dial).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    let sabm = Frame::command_u(id("N7LEM"), id("W2VY"), Unnumbered::Sabm, Poll::Poll);
    assert_eq!(station.sent_frame().await, along(sabm, OUT_FOR_W2VY));
    let ua = Frame::response_u(id("W2VY"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    station.hears(&along(ua, BACK_TO_W2VY));
    let circuit = connected::<Ax25>(outcome(&mut events).await);

    let mut attached = station.attach_ax25(&client, &circuit.circuit).await.unwrap();
    attached.writes(writes(0x01, b"x25"));
    let expected = along(frame("W2VY", "N7LEM", (0, 0), 0x01, b"x25"), OUT_FOR_W2VY);
    assert_eq!(station.sent_frame().await, expected);
    station.hears(&along(frame("N7LEM", "W2VY", (0, 1), 0x01, b"x25 back"), BACK_TO_W2VY));
    assert_eq!(attached.reads().await, reads(0x01, b"x25 back"));
}
