// SPDX-License-Identifier: ISC

use std::net::SocketAddr;

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use urf::packet::{
    Arrival, Circuit, Closed, Dialing, Error, Gone, Handle, NotConnected, Received, Rung, Step,
    Unsent,
};
use urf::wire::OptionRefused;

use super::*;

pub(super) struct Cable {
    at: SocketAddr,
    to: watch::Sender<Option<SocketAddr>>,
}

impl Cable {
    pub(super) async fn to(station: &Station) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let to = watch::Sender::new(Some(station.serve().await));
        let plugged = to.subscribe();
        tokio::spawn(async move {
            loop {
                let (near, _) = listener.accept().await.unwrap();
                tokio::spawn(join(near, plugged.clone()));
            }
        });
        Self { at, to }
    }

    pub(super) fn at(&self) -> SocketAddr {
        self.at
    }

    pub(super) fn cut(&self) {
        self.to.send_replace(None);
    }

    pub(super) fn mend(&self, to: SocketAddr) {
        self.to.send_replace(Some(to));
    }

    async fn registered(&self) -> Handle {
        registered(self.at).await
    }
}

pub(super) async fn registered(at: SocketAddr) -> Handle {
    Handle::register(urf::dial::dial_lazy(&at.into())).await.unwrap()
}

async fn join(mut near: TcpStream, mut plugged: watch::Receiver<Option<SocketAddr>>) {
    let Some(to) = *plugged.borrow_and_update() else { return };
    let mut far = TcpStream::connect(to).await.unwrap();
    tokio::select! {
        _ = tokio::io::copy_bidirectional(&mut near, &mut far) => {}
        _ = plugged.changed() => {}
    }
}

impl Station {
    pub(super) async fn serve(&self) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
        let served = crate::api::serving::server(&self.service).serve_with_incoming(incoming);
        tokio::spawn(served);
        at
    }

    async fn rings_until_heard(&self, call: &str, at: &mut urf::packet::Endpoint<Ax25>) {
        loop {
            self.hears(&sabm("N7LEM", call));
            tokio::select! {
                arrival = at.next() => {
                    assert!(matches!(arrival, Some(Arrival::Ring(_))), "{arrival:?}");
                    return;
                }
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    }

    pub(super) async fn client(&self) -> Handle {
        registered(self.serve().await).await
    }
}

pub(super) async fn soon<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(SOON, what).await.expect("it happens soon")
}

fn here() -> ax25::Dial {
    ax25::Dial { destination: id("KZ2X-7"), port: None, ..to_w1aw("N7LEM") }
}

pub(super) async fn ring(endpoint: &mut urf::packet::Endpoint<Ax25>) -> Rung<Ax25> {
    match soon(endpoint.next()).await {
        Some(Arrival::Ring(rung)) => rung,
        other => panic!("{other:?} is not a ring"),
    }
}

async fn circuit_between(caller: &Handle, called: &Handle) -> (Circuit<Ax25>, Circuit<Ax25>) {
    let mut endpoint = called.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    let dialing = caller.dial::<Ax25>(here()).await.unwrap();
    let mut rung = ring(&mut endpoint).await;
    let answered = soon(rung.answer(Settings::default())).await.unwrap();
    (soon(dialing.connected()).await.unwrap(), answered)
}

fn shutdown() -> Closed<Ax25> {
    Closed::Ended(Cause::Protocol(ax25::Ended::Shutdown))
}

pub(super) fn disconnected() -> Closed<Ax25> {
    Closed::Ended(Cause::Protocol(ax25::Ended::Disconnected))
}

#[tokio::test]
async fn a_call_is_dialed_rung_answered_carries_packets_and_is_disconnected() {
    let station = station();
    let (caller, called) = (station.client().await, station.client().await);
    let mut endpoint = called.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    let dialing = caller.dial::<Ax25>(here()).await.unwrap();
    let mut rung = ring(&mut endpoint).await;
    assert_eq!((rung.caller().remote, rung.caller().local), (id("N7LEM"), id("KZ2X-7")));
    let mut theirs = soon(rung.answer(Settings::default())).await.unwrap();
    let mut ours = soon(dialing.connected()).await.unwrap();
    assert_eq!(ours.established().remote, id("KZ2X-7"));

    ours.send(Bytes::from_static(b"hello")).await.unwrap();
    assert_eq!(soon(theirs.recv()).await, Received::Packet(Bytes::from_static(b"hello")));
    theirs.send(Bytes::from_static(b"hi")).await.unwrap();
    assert_eq!(soon(ours.recv()).await, Received::Packet(Bytes::from_static(b"hi")));
    assert_eq!(soon(ours.status()).await.unwrap().figures.packets_sent, 1);

    assert_eq!(soon(ours.disconnect(None)).await, shutdown());
    assert_eq!(soon(theirs.recv()).await, Received::Closed(disconnected()));
    assert_eq!(soon(theirs.recv()).await, Received::Closed(disconnected()));
    assert_eq!(theirs.send(Bytes::from_static(b"?")).await, Err(Unsent::Closed));
}

fn numbered(n: u32) -> Bytes {
    let mut packet = vec![b'.'; 200];
    packet[..4].copy_from_slice(&n.to_be_bytes());
    packet.into()
}

#[tokio::test]
async fn every_packet_written_arrives_once_and_in_order_though_the_connection_is_lost() {
    const PACKETS: u32 = 600;
    let station = station();
    let cable = Cable::to(&station).await;
    let (caller, called) = (cable.registered().await, station.client().await);
    let (ours, mut theirs) = circuit_between(&caller, &called).await;
    let writing = tokio::spawn(async move {
        for n in 0..PACKETS {
            ours.send(numbered(n)).await.unwrap();
        }
        ours.disconnect(None).await
    });
    let plugged = *cable.to.borrow();
    for n in 0..PACKETS {
        if n % 100 == 50 {
            cable.cut();
            cable.mend(plugged.unwrap());
        }
        assert_eq!(soon(theirs.recv()).await, Received::Packet(numbered(n)));
    }
    assert_eq!(soon(theirs.recv()).await, Received::Closed(disconnected()));
    assert_eq!(soon(writing).await.unwrap(), shutdown());
}

#[tokio::test]
async fn what_is_lost_on_the_way_to_a_reader_is_told_to_the_byte() {
    const PACKETS: u32 = 3000;
    let station = station();
    let cable = Cable::to(&station).await;
    let (caller, called) = (cable.registered().await, station.client().await);
    let (mut ours, theirs) = circuit_between(&caller, &called).await;
    tokio::spawn(async move {
        for n in 0..PACKETS {
            theirs.send(numbered(n)).await.unwrap();
        }
        theirs.disconnect(None).await
    });
    let plugged = *cable.to.borrow();
    let (mut read, mut missed, mut packets) = (0, 0, 0);
    loop {
        match soon(ours.recv()).await {
            Received::Packet(packet) => {
                read += packet.len() as u64;
                packets += 1;
                if packets == 50 || packets == 500 {
                    cable.cut();
                    cable.mend(plugged.unwrap());
                }
            }
            Received::Lost { cause, bytes } => {
                assert_eq!(cause, Cause::Local(Local::Detached));
                missed += bytes.unwrap();
            }
            Received::Closed(closed) => {
                assert_eq!(closed, disconnected());
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(read + missed, u64::from(PACKETS) * 200);
    assert!(missed > 0, "each loss of the connection lost what was on its way");
}

#[tokio::test]
async fn a_call_being_dialed_is_found_again_after_the_connection_is_lost() {
    let station = station();
    let cable = Cable::to(&station).await;
    let caller = cable.registered().await;
    let mut dialing: Dialing<Ax25> = caller.dial(to_w1aw("N7LEM")).await.unwrap();
    assert!(matches!(soon(dialing.next()).await, Some(Step::Dialing { .. })));
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    let plugged = *cable.to.borrow();
    cable.cut();
    station.hears(&response(Unnumbered::Ua, "N7LEM"));
    cable.mend(plugged.unwrap());
    let circuit = loop {
        match soon(dialing.next()).await {
            Some(Step::Progress(_)) => {}
            Some(Step::Connected(circuit)) => break circuit,
            Some(Step::Dialing { .. }) => panic!("the call is named once"),
            Some(Step::Failed(why)) => panic!("{why}"),
            None => panic!("the call has an outcome"),
        }
    };
    assert_eq!(circuit.established().remote, id("W1AW"));
    assert!(dialing.next().await.is_none());
}

#[tokio::test]
async fn a_call_refused_says_so_in_its_protocols_terms() {
    let station = station();
    let caller = station.client().await;
    let dialing: Dialing<Ax25> = caller.dial(to_w1aw("N7LEM")).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Dm, "N7LEM"));
    let Err(NotConnected::Failed(cause)) = soon(dialing.connected()).await else {
        panic!("W1AW refused the call");
    };
    assert_eq!(cause, Cause::Protocol(ax25::NotConnected::Refused));
}

#[tokio::test]
async fn a_call_no_longer_followed_is_abandoned() {
    let station = station();
    let caller = station.client().await;
    let dialing: Dialing<Ax25> = caller.dial(to_w1aw("N7LEM")).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    drop(dialing);
    station.hears(&response(Unnumbered::Ua, "N7LEM"));
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Disc));
}

#[tokio::test]
async fn a_call_still_ringing_when_the_connection_is_lost_is_given_once() {
    let station = station();
    let cable = Cable::to(&station).await;
    let called = cable.registered().await;
    let mut endpoint = called.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let mut first = ring(&mut endpoint).await;
    let plugged = *cable.to.borrow();
    cable.cut();
    cable.mend(plugged.unwrap());
    station.hears(&sabm("W1AW", "KZ2X-7"));
    let second = ring(&mut endpoint).await;
    assert_eq!((first.caller().remote, second.caller().remote), (id("N7LEM"), id("W1AW")));
    let circuit = soon(first.answer(Settings::default())).await.unwrap();
    assert_eq!(circuit.established().remote, id("N7LEM"));
}

#[tokio::test]
async fn a_call_let_go_of_unanswered_is_rejected() {
    let station = station();
    let called = station.client().await;
    let mut endpoint = called.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    drop(ring(&mut endpoint).await);
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Dm));
}

#[tokio::test]
async fn an_endpoint_let_go_of_is_closed_and_its_name_is_free() {
    let station = station();
    let (first, second) = (station.client().await, station.client().await);
    let endpoint = first.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    let held = second.bind::<Ax25>(ax25("KZ2X-7")).await.err().and_then(|why| why.reason());
    assert_eq!(held, Some(ErrorReason::InUse));
    drop(endpoint);
    soon(async {
        while second.bind::<Ax25>(ax25("KZ2X-7")).await.is_err() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_client_of_a_restarted_packetd_registers_once_loses_its_circuits_and_binds_again() {
    let (before, after) = (station(), station());
    let cable = Cable::to(&before).await;
    let (caller, called) = (before.client().await, cable.registered().await);
    let mut registration = called.registration();
    let (_ours, mut theirs) = circuit_between(&caller, &called).await;
    let mut endpoints = Vec::new();
    for call in ["KZ2X-8", "KZ2X-9"] {
        endpoints.push((call, called.bind::<Ax25>(ax25(call)).await.unwrap()));
    }
    cable.cut();
    cable.mend(after.serve().await);
    assert_eq!(soon(theirs.recv()).await, Received::Closed(Closed::Gone(Gone::Forgotten)));
    soon(registration.changed()).await.unwrap();
    registration.mark_unchanged();
    for (call, endpoint) in &mut endpoints {
        soon(after.rings_until_heard(call, endpoint)).await;
    }
    assert!(!registration.has_changed().unwrap());
}

#[tokio::test]
async fn a_packet_larger_than_the_circuit_takes_is_not_sent() {
    let station = station();
    let client = station.client().await;
    let (ours, mut theirs) = circuit_between(&client, &client).await;
    let largest = ours.established().largest_packet;
    let whole = Bytes::from(vec![0; largest as usize]);
    let length = whole.len() + 1;
    let too_large = ours.send(Bytes::from(vec![0; length])).await;
    assert_eq!(too_large, Err(Unsent::TooLarge { length, largest }));
    ours.send(whole.clone()).await.unwrap();
    assert_eq!(soon(theirs.recv()).await, Received::Packet(whole));
}

#[tokio::test]
async fn what_is_written_is_cut_at_the_length_asked_for_or_at_the_largest_packet() {
    let station = station();
    let client = station.client().await;
    let (ours, mut theirs) = circuit_between(&client, &client).await;
    let writer = ours.writer();
    let largest = writer.largest_packet();
    writer.write(Bytes::from_static(b"CQ CQ DE"), 3).await.unwrap();
    for packet in [&b"CQ "[..], b"CQ ", b"DE"] {
        assert_eq!(soon(theirs.recv()).await, Received::Packet(Bytes::from_static(packet)));
    }
    writer.write(Bytes::from(vec![0; largest as usize + 1]), u32::MAX).await.unwrap();
    for length in [largest as usize, 1] {
        assert_eq!(soon(theirs.recv()).await, Received::Packet(Bytes::from(vec![0; length])));
    }
}

#[tokio::test]
async fn an_option_is_set_read_and_refused_in_its_place_among_the_packets() {
    let station = station();
    let client = station.client().await;
    let dialing: Dialing<Ax25> = client.dial(to_w1aw("N7LEM")).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Ua, "N7LEM"));
    let circuit = soon(dialing.connected()).await.unwrap();
    let paclen = ax25::Setting::Paclen(Bounded::new(64).unwrap());
    let writer = circuit.writer();
    assert_eq!(soon(writer.set(paclen.clone())).await, Ok(Ok(paclen.clone())));
    assert_eq!(soon(writer.get(ax25::OptionName::Paclen)).await, Ok(Ok(paclen)));
    let compression = ax25::Setting::Compression(true);
    assert_eq!(soon(writer.set(compression)).await, Ok(Err(OptionRefused::NotLive)));
}

#[tokio::test]
async fn a_circuit_let_go_of_is_disconnected_once_what_was_written_is_sent() {
    let station = station();
    let client = station.client().await;
    let (ours, mut theirs) = circuit_between(&client, &client).await;
    let writer = ours.writer();
    ours.send(Bytes::from_static(b"73")).await.unwrap();
    drop(ours);
    assert_eq!(soon(theirs.recv()).await, Received::Packet(Bytes::from_static(b"73")));
    assert_eq!(soon(theirs.recv()).await, Received::Closed(disconnected()));
    assert_eq!(writer.send(Bytes::from_static(b"?")).await, Err(Unsent::Closed));
}

#[tokio::test]
async fn an_abort_does_not_wait_behind_packets_the_far_end_is_not_reading() {
    let station = station();
    let client = station.client().await;
    let (ours, _theirs) = circuit_between(&client, &client).await;
    let writer = ours.writer();
    let stuck = tokio::spawn(async move {
        for n in 0.. {
            if writer.send(numbered(n)).await.is_err() {
                return;
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!stuck.is_finished());
    assert_eq!(soon(ours.abort(None)).await, Closed::Ended(Cause::Local(Local::Aborted)));
    soon(stuck).await.unwrap();
}

#[tokio::test]
async fn a_request_packetd_refuses_gives_the_reason() {
    let station = station();
    let client = station.client().await;
    let nowhere = port::Name::parse("hf").unwrap();
    let dial = ax25::Dial { port: Some(nowhere), ..to_w1aw("N7LEM") };
    let refused = client.dial::<Ax25>(dial).await.err().unwrap();
    assert!(matches!(refused, Error::Refused(_)), "{refused:?}");
    assert_eq!(refused.reason(), Some(ErrorReason::NoSuchPort));
}

#[tokio::test]
async fn a_client_that_unregistered_is_registered_anew_by_its_next_request() {
    let station = station();
    let client = station.client().await;
    client.unregister().await.unwrap();
    let mut registration = client.registration();
    client.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    assert!(registration.has_changed().unwrap());
    registration.mark_unchanged();
}

#[tokio::test]
async fn an_arngll_endpoint_hears_the_packets_for_its_address() {
    use protocol::arngll::FrameInfo;
    use urf::types::arngll::{Address, testing::ham};
    use urf::wire::arngll::{Arngll, Bind, ListenEvent, Name};
    let station = station();
    let client = station.client().await;
    let (address, port) = (Address::parse("KZ2X").unwrap(), port::Name::parse("vhf").unwrap());
    let name = Name { address, port, groups: vec![] };
    let mut endpoint = client.bind::<Arngll>(Bind { name }).await.unwrap();
    let raw = FrameInfo::data(ham("KZ2X"), ham("N7LEM"), None).to_vec(b"hello");
    station.switch.route_frame(VHF, &raw);
    let Some(ListenEvent::Received(heard)) = soon(endpoint.next()).await else {
        panic!("a packet was sent to it");
    };
    assert_eq!(heard.source, Address::parse("N7LEM").unwrap());
    assert_eq!(heard.payload, Bytes::from_static(b"hello"));
}

#[tokio::test]
async fn an_endpoint_whose_binding_is_not_waited_for_is_closed() {
    let station = station();
    let (first, second) = (station.client().await, station.client().await);
    for _ in 0..20 {
        let binding = first.bind::<Ax25>(ax25("KZ2X-7"));
        let _ = tokio::time::timeout(Duration::from_micros(500), binding).await;
    }
    soon(async {
        while second.bind::<Ax25>(ax25("KZ2X-7")).await.is_err() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_call_whose_dialing_is_not_waited_for_is_abandoned() {
    let station = station();
    let client = station.client().await;
    let mut dialing = std::pin::pin!(client.dial::<Ax25>(to_w1aw("N7LEM")));
    let polled = std::future::poll_fn(|cx| std::task::Poll::Ready(dialing.as_mut().poll(cx)));
    assert!(polled.await.is_pending());
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    dialing.set(client.dial::<Ax25>(to_w1aw("N7LEM")));
    station.hears(&response(Unnumbered::Ua, "N7LEM"));
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Disc));
}

#[tokio::test]
async fn a_program_that_writes_and_never_reads_is_made_to_wait() {
    let station = station();
    let client = station.client().await;
    let (ours, mut theirs) = circuit_between(&client, &client).await;
    for n in 0..16 {
        theirs.send(numbered(n)).await.unwrap();
    }
    tokio::spawn(async move { while !matches!(theirs.recv().await, Received::Closed(_)) {} });
    soon(async {
        while ours.status().await.unwrap().figures.bytes_received < 16 * 200 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    let mut written = 0;
    while tokio::time::timeout(Duration::from_millis(300), ours.send(numbered(0))).await.is_ok() {
        written += 200;
        assert!(written < 1024 * 1024, "nothing made it wait");
    }
}

#[tokio::test]
async fn a_call_whose_answer_is_not_waited_for_is_disconnected() {
    let station = station();
    let called = station.client().await;
    let mut endpoint = called.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let mut rung = ring(&mut endpoint).await;
    {
        let mut answer = std::pin::pin!(rung.answer(Settings::default()));
        let polled = std::future::poll_fn(|cx| std::task::Poll::Ready(answer.as_mut().poll(cx)));
        assert!(polled.await.is_pending());
        assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Ua));
    }
    drop(rung);
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Disc));
}

#[tokio::test]
async fn a_call_whose_answer_packetd_refuses_rings_on_and_can_be_answered_again() {
    let station = station();
    let called = station.client().await;
    let mut endpoint = called.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    let _attachment = station.text_on_a_layer_3_link();
    let mut rung = ring(&mut endpoint).await;
    let compression = Settings::new(vec![ax25::Setting::Compression(true)]).unwrap();
    match soon(rung.answer(compression)).await {
        Err(NotConnected::Error(why)) => assert_eq!(why.reason(), Some(ErrorReason::NotLive)),
        Err(why) => panic!("{why}"),
        Ok(_) => panic!("the link is already up"),
    }
    assert!(soon(rung.answer(Settings::default())).await.is_ok());
}

#[tokio::test]
async fn the_monitor_gives_the_frames_asked_for_and_goes_on_after_the_connection_is_lost() {
    use urf::wire::monitor::{Ax25Filter, Direction, Event, Frame, Watch, Watched};
    let station = station();
    let cable = Cable::to(&station).await;
    let client = cable.registered().await;
    let from = |call: &str| Ax25Filter { sources: vec![id(call).into()], ..Default::default() };
    let watch = Watch {
        watched: Watched::Frames,
        ports: vec![port::Name::parse("vhf").unwrap()],
        directions: vec![Direction::Received],
        ax25: Some(from("N7LEM")),
        arngll: None,
    };
    let mut monitor = client.monitor(watch).await.unwrap();
    let source = |event| match event {
        Event::Observed(observed) => match observed.frame {
            Frame::Ax25(seen) => seen.frame.src,
            other => panic!("{other:?} is not an AX.25 frame"),
        },
        other => panic!("{other:?} is not a frame"),
    };
    station.hears(&sabm("W1AW", "KZ2X-7"));
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    assert_eq!(source(soon(monitor.next()).await.unwrap()), id("N7LEM"));
    let plugged = *cable.to.borrow();
    cable.cut();
    cable.mend(plugged.unwrap());
    soon(async {
        loop {
            station.hears(&sabm("N7LEM", "KZ2X-7"));
            tokio::select! {
                event = monitor.next() => {
                    assert_eq!(source(event.unwrap()), id("N7LEM"));
                    break;
                }
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    })
    .await;
}

#[tokio::test]
async fn packets_are_sent_and_one_packetd_refuses_gives_the_reason() {
    let station = station();
    let client = station.client().await;
    let packet = ax25::Send {
        port: port::Name::parse("vhf").unwrap(),
        source: id("N7LEM"),
        destination: id("APRS"),
        via: Via::DIRECT,
        pid: ax25::ClientPid::TEXT,
        info: Bytes::from_static(b"!hi"),
        mode: None,
    };
    client.send(packet.clone()).await.unwrap();
    assert_eq!(station.sends().await, (id("APRS"), UnnumberedKind::Ui));
    let frame = urf::types::ax25::Frame {
        src: id("N7LEM"),
        dst: id("W1AW"),
        via: Vec::new(),
        control: sabm("N7LEM", "W1AW").control(),
        pid: None,
        info: Bytes::new(),
    };
    let raw = ax25::SendRaw { port: packet.port.clone(), frame, mode: None };
    let refused = client.send_raw(raw.clone()).await.unwrap_err();
    assert_eq!(refused.reason(), Some(ErrorReason::SourceNotBound));
    let _endpoint = client.bind::<Ax25>(ax25("N7LEM")).await.unwrap();
    client.send_raw(raw).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    let sent = client
        .send_arngll(packets::message(urf::wire::arngll::Destination::AllStations))
        .await
        .unwrap();
    assert_eq!(sent, urf::wire::arngll::Sent { acknowledged: false, tries: 1 });
}

#[tokio::test]
async fn the_stations_identity_neighbors_and_routes_are_set_and_read_back() {
    use urf::wire::station::{Configuration, Neighbor, NeighborRemove, RouteRemove};
    let station = station_with(true, true);
    let client = station.client().await;
    let configure = Configure { identity: identity(), expected_generation: None };
    let generation = client.configure(configure).await.unwrap();
    let in_force = Configuration { generation, identity: identity() };
    assert_eq!(client.configuration().await.unwrap(), in_force);

    let vhf = port::Name::parse("vhf").unwrap();
    let neighbor = Neighbor {
        port: vhf.clone(),
        callsign: id("N7LEM"),
        via: Via::DIRECT,
        mode: None,
        netrom: None,
    };
    client.neighbor_add(neighbor.clone()).await.unwrap();
    let neighbors = client.neighbors().await.unwrap();
    assert_eq!(neighbors.iter().map(|n| &n.neighbor).collect::<Vec<_>>(), [&neighbor]);

    let route = rose::Route {
        prefix: X121::parse_str("2043000000").unwrap(),
        digits: Bounded::new(4).unwrap(),
        neighbor: id("N7LEM"),
        port: vhf.clone(),
    };
    client.route_add(route.clone()).await.unwrap();
    assert_eq!(client.routes().await.unwrap().rose, std::slice::from_ref(&route));
    let remove = NeighborRemove { port: vhf.clone(), callsign: id("N7LEM") };
    let refused = client.neighbor_remove(remove.clone()).await.unwrap_err();
    assert_eq!(refused.reason(), Some(ErrorReason::NeighborInUse));
    client.route_remove(RouteRemove::Rose(route)).await.unwrap();
    client.neighbor_remove(remove).await.unwrap();
    assert_eq!(client.neighbors().await.unwrap(), []);
    assert_eq!(client.routes().await.unwrap().rose, []);
}

#[tokio::test]
async fn a_client_reads_what_packetd_is_and_what_it_holds() {
    let station = station();
    let client = station.client().await;
    let names: Vec<_> =
        client.ports().await.unwrap().into_iter().map(|port| port.name.to_string()).collect();
    assert_eq!(names, ["vhf", "uhf", "LOCAL"]);
    let info = client.info().await.unwrap();
    assert_eq!((info.ax25.is_some(), info.netrom.is_some()), (true, false));
    let _endpoint = client.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    let held = client.objects().await.unwrap().ax25.endpoints;
    assert_eq!(held.into_iter().map(|of| of.name).collect::<Vec<_>>(), [ax25("KZ2X-7").name]);
}

#[tokio::test]
async fn a_monitor_let_go_of_stops_watching() {
    use urf::wire::monitor::{Watch, Watched};
    let station = station();
    let client = station.client().await;
    let watch = Watch {
        watched: Watched::Both,
        ports: Vec::new(),
        directions: Vec::new(),
        ax25: None,
        arngll: None,
    };
    let monitor = client.monitor(watch).await.unwrap();
    assert!(station.switch.monitor().any());
    drop(monitor);
    soon(async {
        while station.switch.monitor().any() {
            station.hears(&sabm("N7LEM", "W1AW"));
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}
