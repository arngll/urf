// SPDX-License-Identifier: ISC

use super::*;

const STREAM: ax25::wire::Setting = ax25::wire::Setting::Stream(true);

fn paclen(length: u32) -> ax25::wire::Setting {
    ax25::wire::Setting::Paclen(Bounded::new(length).unwrap())
}

impl Station {
    async fn sends_i_frame(&self) -> (Pid, Bytes) {
        let frame = self.sent_frame().await;
        (frame.pid().expect("an I frame has a PID"), frame.info().clone())
    }
}

fn i_frame(pid: impl Into<Pid>, info: &'static [u8]) -> (Pid, Bytes) {
    (pid.into(), Bytes::from_static(info))
}

#[tokio::test]
async fn a_call_answered_as_a_stream_is_cut_at_its_paclen_and_says_so() {
    let station = station();
    let client = station.registered().await;
    let (_endpoint, _events, ringing) = station.ringing(&client).await;
    let options = vec![STREAM, paclen(4)];
    let answered = station.answer_ax25_with(&client, &ringing, options).await.unwrap();
    let circuit = connected(answered);
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Ua));
    let attached = station.attach_ax25(&client, &circuit.circuit).await.unwrap();
    attached.writes(packet(b"0123456789"));
    attached.writes(calls::AttachRequest::Flush);
    for piece in [&b"0123"[..], b"4567", b"89"] {
        assert_eq!(station.sends_i_frame().await, i_frame(Pid::NoLayer3, piece));
    }
}

#[tokio::test]
async fn a_call_placed_as_a_stream_under_a_pid_is_cut_and_goes_under_it() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, listing("KZ2X-7", &[0xCC])).await.unwrap();
    let pid = ax25::wire::Setting::Pid(ax25::wire::ClientPid::IP);
    let options = Settings::new(vec![STREAM, pid, paclen(4)]).unwrap();
    let dial = ax25::wire::Dial { options, ..to_w1aw() };
    let mut events = station.connect_ax25(&client, &bound.endpoint, dial).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&Frame::response_u(id("KZ2X-7"), id("W1AW"), Unnumbered::Ua, Final::Final));
    let circuit = connected(outcome::<Ax25, _>(&mut events).await);
    let attached = station.attach_ax25(&client, &circuit.circuit).await.unwrap();
    attached.writes(packet(b"012345"));
    for piece in [&b"0123"[..], b"45"] {
        assert_eq!(station.sends_i_frame().await, i_frame(ax25::wire::ClientPid::IP, piece));
    }
}
