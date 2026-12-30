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
    let v2_0 = ax25::wire::Setting::Version(ax25::wire::Version::V2_0);
    let options = Settings::new(vec![v2_0, STREAM, pid, paclen(4)]).unwrap();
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

impl Station {
    async fn attach_end<P, M, W>(
        &self,
        client: &Client,
        circuit: calls::Circuit<P>,
    ) -> Attached<P, M>
    where
        P: Rung,
        M: From<calls::AttachRequest<P>> + Send + 'static,
        calls::AttachRequest<P>: TryFrom<M, Error = calls::Unfit>,
        W: From<calls::AttachEvent<P>> + Send + 'static,
        calls::AttachEvent<P>: TryFrom<W, Error: std::fmt::Debug>,
    {
        let (writes, written) = mpsc::unbounded_channel();
        let first = calls::AttachRequest::<P>::Attach(calls::Attach { circuit });
        assert!(writes.send(first.into()).is_ok());
        let contact = self.service.contact(&from(client, ())).unwrap();
        let written = UnboundedReceiverStream::new(written).map(Ok);
        let attached = self.service.attach_to::<P, M, W>(contact, written);
        let events = attached.await.unwrap().into_inner();
        Attached { writes, events: Box::pin(events.map(|event| Ok(event?.try_into().unwrap()))) }
    }
}

async fn both_ends_are_streams<P: Protocol + std::fmt::Debug, W>(
    mut ends: [Attached<P, W>; 2],
    option: impl Fn() -> (calls::AttachRequest<P>, calls::AttachEvent<P>),
) where
    W: From<calls::AttachRequest<P>>,
    calls::AttachEvent<P>: std::fmt::Debug + PartialEq,
{
    for [writer, reader] in [[0, 1], [1, 0]] {
        let (get, value) = option();
        ends[writer].writes(get);
        assert_eq!(ends[writer].reads().await, value);
        ends[writer].writes(calls::AttachRequest::Flush);
        ends[writer].writes(calls::AttachRequest::Data(Bytes::from_static(b"73")));
        let data = calls::AttachEvent::Data(Bytes::from_static(b"73"));
        assert_eq!(ends[reader].reads().await, data);
    }
}

#[tokio::test]
async fn a_netrom_circuit_is_a_stream_at_each_end_that_asks_for_one() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-7"]), None).await.unwrap();
    let bound = station.bind_netrom(&client, "KZ2X-7", &[]).await.unwrap();
    let mut listening = station.listen_netrom(&client, &bound.endpoint).await.unwrap();
    let options = Settings::new(vec![netrom::wire::Setting::Stream(true)]).unwrap();
    let called = netrom::wire::Called::Node(id("KZ2X-7"));
    let dial = netrom::wire::Dial { options: options.clone(), ..to_node(called) };
    let mut events = station.dial_netrom(&client, dial).await.unwrap();
    let _: calls::Dialed<Netrom> = dialing(&mut events).await;
    let ring: Ring<Netrom> = rung(&mut listening).await;
    let answer = calls::Answer::<Netrom> { ringing: ring.ringing, options };
    let answer = v1::answer_request::Protocol::Netrom(answer.into());
    let answered = station.answer(&client, answer).await.unwrap();
    let v1::answer_reply::Protocol::Netrom(answered) = answered else { panic!("{answered:?}") };
    let answered = connected::<Netrom>(answered.try_into().unwrap());
    let placed = connected::<Netrom>(outcome(&mut events).await);

    type Request = v1::netrom::AttachRequest;
    type Event = v1::netrom::AttachEvent;
    let ends = [
        station.attach_end::<Netrom, Request, Event>(&client, answered.circuit).await,
        station.attach_end::<Netrom, Request, Event>(&client, placed.circuit).await,
    ];
    both_ends_are_streams(ends, || {
        let get = calls::Control::Get(netrom::wire::OptionName::Stream);
        let value = calls::Response::Option(netrom::wire::Setting::Stream(true));
        (calls::AttachRequest::Control(get), calls::AttachEvent::Response(value))
    })
    .await;
}

#[tokio::test]
async fn a_rose_circuit_is_a_stream_at_each_end_that_asks_for_one() {
    let station = station_with(true, true);
    let client = station.registered().await;
    station.configure(&client, identity(), None).await.unwrap();
    let address = "2043651001".parse::<X121>().unwrap();
    let name = rose::wire::Station { address, ax25: id("KZ2X-7") };
    let endpoint = station.bind_rose(&client, name).await.unwrap();
    let mut listening = station.listen_rose(&client, endpoint).await;
    let options = Settings::new(vec![rose::wire::Setting::Stream(true)]).unwrap();
    let dial = rose::wire::Dial {
        destination: address,
        called: Some(id("KZ2X-7")),
        via: rose::wire::Digipeaters::DIRECT,
        options: options.clone(),
        user_data: Default::default(),
    };
    let covered = "2043651002".parse::<X121>().unwrap();
    let source = rose::wire::Station { address: covered, ax25: id("N7LEM") };
    let mut events = station.dial_rose(&client, source, dial).await.unwrap();
    let _: calls::Dialed<Rose> = dialing(&mut events).await;
    let ring: Ring<Rose> = rung(&mut listening).await;
    let answer = calls::Answer::<Rose> { ringing: ring.ringing, options };
    let answer = v1::answer_request::Protocol::Rose(answer.into());
    let answered = station.answer(&client, answer).await.unwrap();
    let v1::answer_reply::Protocol::Rose(answered) = answered else { panic!("{answered:?}") };
    let answered = connected::<Rose>(answered.try_into().unwrap());
    let placed = connected::<Rose>(outcome(&mut events).await);

    type Request = v1::rose::AttachRequest;
    type Event = v1::rose::AttachEvent;
    let ends = [
        station.attach_end::<Rose, Request, Event>(&client, answered.circuit).await,
        station.attach_end::<Rose, Request, Event>(&client, placed.circuit).await,
    ];
    both_ends_are_streams(ends, || {
        let get = calls::Control::Get(rose::wire::OptionName::Stream);
        let value = calls::Response::Option(rose::wire::Setting::Stream(true));
        (calls::AttachRequest::Control(get), calls::AttachEvent::Response(value))
    })
    .await;
}
