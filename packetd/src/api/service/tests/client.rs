// SPDX-License-Identifier: ISC

use tokio::net::UnixStream;
use tokio::sync::watch;
use urf::dial;
use urf::listen::Socket;
use urf::packet::wire::{OptionRefused, Setting as _};
use urf::packet::{
    Arrival, Circuit, Closed, Control, Dialing, Error, Gone, Handle, NotConnected, Received, Rung,
    Unsent,
};

use super::*;

pub(super) struct Cable {
    at: SocketPath,
    to: watch::Sender<Option<SocketPath>>,
    joined: Arc<()>,
}

impl Cable {
    pub(super) async fn to(station: &Station) -> Self {
        Self::between(station.socket("cable.sock"), station.serve().await).await
    }

    pub(super) async fn between(at: SocketPath, far: SocketPath) -> Self {
        let listener = urf::listen::bind(&Listen::Unix(at.path().into())).await.unwrap();
        let mut incoming = listener.incoming();
        let to = watch::Sender::new(Some(far));
        let plugged = to.subscribe();
        let joined = Arc::new(());
        let each = Arc::downgrade(&joined);
        tokio::spawn(async move {
            loop {
                let near = incoming.next().await.unwrap().unwrap();
                let (plugged, each) = (plugged.clone(), each.upgrade());
                tokio::spawn(async move {
                    join(near, plugged).await;
                    drop(each);
                });
            }
        });
        Self { at, to, joined }
    }

    pub(super) fn at(&self) -> &SocketPath {
        &self.at
    }

    fn joined(&self) -> usize {
        Arc::strong_count(&self.joined) - 1
    }

    pub(super) fn cut(&self) {
        self.to.send_replace(None);
    }

    pub(super) fn mend(&self, to: SocketPath) {
        self.to.send_replace(Some(to));
    }

    async fn registered(&self) -> Handle {
        registered(self.at()).await
    }
}

pub(super) async fn registered(at: &SocketPath) -> Handle {
    Handle::register(dial::dial_lazy(&at.clone().into())).await.unwrap()
}

async fn join(mut near: Socket, mut plugged: watch::Receiver<Option<SocketPath>>) {
    let to = plugged.borrow_and_update().clone();
    let Some(to) = to else { return };
    let mut far = UnixStream::connect(to.path()).await.unwrap();
    tokio::select! {
        _ = tokio::io::copy_bidirectional(&mut near, &mut far) => {}
        _ = plugged.changed() => {}
    }
}

impl Station {
    pub(super) fn socket(&self, name: &str) -> SocketPath {
        SocketPath::new(self.dir.path().join(name)).unwrap()
    }

    pub(super) async fn serve(&self) -> SocketPath {
        let at = self.socket("served.sock");
        let bound = urf::listen::bind(&Listen::Unix(at.path().into())).await.unwrap();
        let served = crate::api::serving::clients(&self.service, HealthReporter::new());
        tokio::spawn(urf::listen::serve(bound.incoming(), served));
        at
    }

    pub(super) async fn serve_control(&self) -> SocketPath {
        let at = self.socket(CONTROL);
        crate::api::serving::serve_control(&self.service, &at).await.unwrap();
        at
    }

    pub(super) async fn control(&self) -> Control {
        Control::over(dial::dial_lazy(&self.serve_control().await.into()))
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
        registered(&self.serve().await).await
    }
}

pub(super) async fn soon<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(SOON, what).await.expect("it happens soon")
}

pub(super) fn n7lem() -> ax25::wire::Name {
    ax25("N7LEM").name
}

pub(super) fn here() -> ax25::wire::Dial {
    ax25::wire::Dial { destination: id("KZ2X-7"), port: None, ..to_w1aw() }
}

pub(super) async fn ring(endpoint: &mut urf::packet::Endpoint<Ax25>) -> Rung<Ax25> {
    match soon(endpoint.next()).await {
        Some(Arrival::Ring(rung)) => rung,
        other => panic!("{other:?} is not a ring"),
    }
}

async fn circuit_between(caller: &Handle, called: &Handle) -> (Circuit<Ax25>, Circuit<Ax25>) {
    let mut endpoint = called.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    let dialing = caller.dial::<Ax25>(n7lem(), here()).await.unwrap();
    let mut rung = ring(&mut endpoint).await;
    let answered = soon(rung.answer(Settings::default())).await.unwrap();
    (soon(dialing.connected()).await.unwrap(), answered)
}

fn shutdown() -> Closed<Ax25> {
    Closed::Ended(Cause::Protocol(ax25::wire::Ended::Shutdown))
}

pub(super) fn disconnected() -> Closed<Ax25> {
    Closed::Ended(Cause::Protocol(ax25::wire::Ended::Disconnected))
}

#[tokio::test]
async fn a_call_is_dialed_rung_answered_carries_packets_and_is_disconnected() {
    let station = station();
    let (caller, called) = (station.client().await, station.client().await);
    let mut endpoint = called.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    let dialing = caller.dial::<Ax25>(n7lem(), here()).await.unwrap();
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
async fn a_circuit_is_disconnected_in_order_when_its_clients_connection_is_lost() {
    let station = station();
    let cable = Cable::to(&station).await;
    let (caller, called) = (cable.registered().await, station.client().await);
    let (mut ours, mut theirs) = circuit_between(&caller, &called).await;
    for n in 0..3 {
        ours.send(numbered(n)).await.unwrap();
    }
    assert_eq!(soon(theirs.recv()).await, Received::Packet(numbered(0)));
    soon(async { while ours.status().await.unwrap().figures.packets_sent < 3 {} }).await;
    cable.cut();
    for n in 1..3 {
        assert_eq!(soon(theirs.recv()).await, Received::Packet(numbered(n)));
    }
    assert_eq!(soon(theirs.recv()).await, Received::Closed(disconnected()));
    let gone = soon(ours.recv()).await;
    assert!(matches!(gone, Received::Closed(Closed::Gone(Gone::OutOfReach(_)))), "{gone:?}");
}

#[tokio::test]
async fn a_call_being_dialed_is_abandoned_when_its_clients_connection_is_lost() {
    let station = station();
    let cable = Cable::to(&station).await;
    let caller = cable.registered().await;
    let dialing: Dialing<Ax25> = caller.dial(n7lem(), to_w1aw()).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    cable.cut();
    let failed = soon(dialing.connected()).await.err();
    assert!(
        matches!(failed, Some(NotConnected::Error(Error::Gone(Gone::OutOfReach(_))))),
        "{failed:?}"
    );
    soon(async {
        while !station.service.0.ax25.all_dialed(Some(Number(0))).is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    station.hears(&response(Unnumbered::Ua, "N7LEM"));
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Disc));
}

#[tokio::test]
async fn a_call_refused_says_so_in_its_protocols_terms() {
    let station = station();
    let caller = station.client().await;
    let dialing: Dialing<Ax25> = caller.dial(n7lem(), to_w1aw()).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Dm, "N7LEM"));
    let Err(NotConnected::Failed(cause)) = soon(dialing.connected()).await else {
        panic!("W1AW refused the call");
    };
    assert_eq!(cause, Cause::Protocol(ax25::wire::NotConnected::Refused));
}

#[tokio::test]
async fn a_call_holds_the_address_it_comes_from_until_its_outcome_is_known() {
    let station = station();
    let (caller, other) = (station.client().await, station.client().await);
    let dialing: Dialing<Ax25> = caller.dial(n7lem(), to_w1aw()).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    let refused = other.bind::<Ax25>(ax25("N7LEM")).await.err().unwrap();
    assert_eq!(refused.reason(), Some(ErrorReason::InUse));
    station.hears(&response(Unnumbered::Ua, "N7LEM"));
    let _circuit = soon(dialing.connected()).await.unwrap();
    soon(async {
        while other.bind::<Ax25>(ax25("N7LEM")).await.is_err() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_call_no_longer_followed_is_abandoned() {
    let station = station();
    let caller = station.client().await;
    let dialing: Dialing<Ax25> = caller.dial(n7lem(), to_w1aw()).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    drop(dialing);
    soon(async {
        while !station.service.0.ax25.all_dialed(Some(Number(0))).is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    station.hears(&response(Unnumbered::Ua, "N7LEM"));
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Disc));
}

#[tokio::test]
async fn a_call_still_ringing_when_the_connection_is_lost_is_rejected() {
    let station = station();
    let cable = Cable::to(&station).await;
    let called = cable.registered().await;
    let mut endpoint = called.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    station.hears(&sabm("N7LEM", "KZ2X-7"));
    let _rung = ring(&mut endpoint).await;
    cable.cut();
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Dm));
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
    let gone = soon(theirs.recv()).await;
    assert!(matches!(gone, Received::Closed(Closed::Gone(Gone::OutOfReach(_)))), "{gone:?}");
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
async fn an_option_is_set_read_and_refused_in_its_place_among_the_packets() {
    let station = station();
    let client = station.client().await;
    let dialing: Dialing<Ax25> = client.dial(n7lem(), to_w1aw()).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Ua, "N7LEM"));
    let circuit = soon(dialing.connected()).await.unwrap();
    let paclen = ax25::wire::Setting::Paclen(Bounded::new(64).unwrap());
    let writer = circuit.writer();
    assert_eq!(soon(writer.set(paclen.clone())).await, Ok(Ok(paclen.clone())));
    assert_eq!(soon(writer.get(ax25::wire::OptionName::Paclen)).await, Ok(Ok(paclen)));
    let compression = ax25::wire::Setting::Compression(true);
    assert_eq!(soon(writer.set(compression)).await, Ok(Err(OptionRefused::NotLive)));
}

#[tokio::test]
async fn a_call_that_joins_a_link_already_up_sets_its_options_on_the_link() {
    use ax25::wire::Setting;
    let station = station();
    let client = station.client().await;
    let dialing: Dialing<Ax25> = client.dial(n7lem(), to_w1aw()).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Ua, "N7LEM"));
    let text = soon(dialing.connected()).await.unwrap();

    let asked = [
        Setting::Window(Bounded::new(2).unwrap()),
        Setting::N2(ax25::N2::new(4).unwrap()),
        Setting::T1(ax25::T1::new(Duration::from_secs(7)).unwrap()),
        Setting::T2(Duration::from_secs(1)),
        Setting::T3(Some(Duration::from_secs(200))),
        Setting::Idle(Some(Duration::from_secs(90))),
    ];
    let pid = Setting::Pid(ax25::wire::ClientPid::try_from(0xCC).unwrap());
    let options = Settings::new([&[pid][..], &asked].concat()).unwrap();
    let joining = ax25::wire::Dial { options, ..to_w1aw() };
    let dialing = client.dial(listing("N7LEM", &[0xCC]).name, joining).await.unwrap();
    let ip = soon(dialing.connected()).await.unwrap();
    for circuit in [&text, &ip] {
        for setting in &asked {
            let in_effect = soon(circuit.writer().get(setting.name())).await;
            assert_eq!(in_effect, Ok(Ok(setting.clone())));
        }
    }
    assert!(station.vhf.is_empty());
}

#[tokio::test]
async fn a_circuits_pid_is_not_changed_while_it_lives() {
    let station = station();
    let client = station.client().await;
    let dialing: Dialing<Ax25> = client.dial(n7lem(), to_w1aw()).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    station.hears(&response(Unnumbered::Ua, "N7LEM"));
    let circuit = soon(dialing.connected()).await.unwrap();
    let ip = ax25::wire::Setting::Pid(ax25::wire::ClientPid::try_from(0xCC).unwrap());
    assert_eq!(soon(circuit.writer().set(ip)).await, Ok(Err(OptionRefused::NotLive)));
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
    let nowhere = "hf".parse::<port::Name>().unwrap();
    let dial = ax25::wire::Dial { port: Some(nowhere), ..to_w1aw() };
    let refused = client.dial::<Ax25>(n7lem(), dial).await.err().unwrap();
    assert!(matches!(refused, Error::Refused(_)), "{refused:?}");
    assert_eq!(refused.reason(), Some(ErrorReason::NoSuchPort));
}

#[tokio::test]
async fn a_client_whose_connection_was_lost_is_registered_anew_by_its_next_request() {
    let station = station();
    let cable = Cable::to(&station).await;
    let client = cable.registered().await;
    let mut registration = client.registration();
    let plugged = cable.to.borrow().clone();
    cable.cut();
    cable.mend(plugged.unwrap());
    soon(async {
        while client.bind::<Ax25>(ax25("KZ2X-7")).await.is_err() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    assert!(registration.has_changed().unwrap());
    registration.mark_unchanged();
}

#[tokio::test]
async fn a_client_let_go_of_leaves_no_connection_behind() {
    let station = station();
    let cable = Cable::to(&station).await;
    let client = cable.registered().await;
    assert_eq!(cable.joined(), 1);
    drop(client);
    soon(async {
        while cable.joined() > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn an_arngll_endpoint_hears_the_packets_for_its_address() {
    use protocol::arngll::FrameInfo;
    use urf::arngll::Address;
    use urf::arngll::testing::ham;
    use urf::arngll::wire::{Arngll, Bind, ListenEvent, Name};
    let station = station();
    let client = station.client().await;
    let (address, port) = (Address::parse("KZ2X").unwrap(), "vhf".parse::<port::Name>().unwrap());
    let name = Name { address, port, groups: vec![], protocols: None };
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
    let mut dialing = std::pin::pin!(client.dial::<Ax25>(n7lem(), to_w1aw()));
    let polled = std::future::poll_fn(|cx| std::task::Poll::Ready(dialing.as_mut().poll(cx)));
    assert!(polled.await.is_pending());
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    dialing.set(client.dial::<Ax25>(n7lem(), to_w1aw()));
    station.hears(&response(Unnumbered::Ua, "N7LEM"));
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Disc));
}

#[tokio::test]
async fn a_program_that_does_not_read_can_still_write() {
    let station = station();
    let client = station.client().await;
    let (ours, mut theirs) = circuit_between(&client, &client).await;
    for n in 0..8 {
        theirs.send(numbered(n)).await.unwrap();
    }
    for n in 0..1024 {
        soon(ours.send(numbered(n))).await.unwrap();
        assert_eq!(soon(theirs.recv()).await, Received::Packet(numbered(n)));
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
    let compression = Settings::new(vec![ax25::wire::Setting::Compression(true)]).unwrap();
    match soon(rung.answer(compression)).await {
        Err(NotConnected::Error(why)) => assert_eq!(why.reason(), Some(ErrorReason::NotLive)),
        Err(why) => panic!("{why}"),
        Ok(_) => panic!("the link is already up"),
    }
    assert!(soon(rung.answer(Settings::default())).await.is_ok());
}

#[tokio::test]
async fn the_monitor_gives_the_frames_asked_for_and_goes_on_after_the_connection_is_lost() {
    use urf::monitor::wire::{Ax25Filter, Direction, Event, Frame, Watch, Watched};
    let station = station();
    let cable = Cable::to(&station).await;
    let client = cable.registered().await;
    let from = |call: &str| Ax25Filter { sources: vec![id(call).into()], ..Default::default() };
    let watch = Watch {
        watched: Watched::Frames,
        ports: vec!["vhf".parse::<port::Name>().unwrap()],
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
    let plugged = cable.to.borrow().clone();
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
    let packet = ax25::wire::Send {
        port: "vhf".parse::<port::Name>().unwrap(),
        source: id("N7LEM"),
        destination: id("APRS"),
        via: Via::DIRECT,
        pid: ax25::wire::ClientPid::TEXT,
        info: Bytes::from_static(b"!hi"),
        mode: None,
    };
    client.send(packet.clone()).await.unwrap();
    assert_eq!(station.sends().await, (id("APRS"), UnnumberedKind::Ui));
    let frame = urf::monitor::Frame {
        src: id("N7LEM"),
        dst: id("W1AW"),
        via: Vec::new(),
        control: sabm("N7LEM", "W1AW").control(),
        pid: None,
        info: Bytes::new(),
    };
    let raw = ax25::wire::SendRaw { port: packet.port.clone(), frame, mode: None };
    let refused = client.send_raw(raw.clone()).await.unwrap_err();
    assert_eq!(refused.reason(), Some(ErrorReason::SourceNotBound));
    let _endpoint = client.bind::<Ax25>(ax25("N7LEM")).await.unwrap();
    client.send_raw(raw).await.unwrap();
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Sabm));
    let sent = client
        .send_arngll(packets::message(urf::arngll::wire::Destination::AllStations))
        .await
        .unwrap();
    assert_eq!(sent, urf::arngll::wire::Sent { acknowledged: false, tries: 1 });
}

#[tokio::test]
async fn a_station_is_tested_and_what_it_answers_comes_back() {
    let station = station();
    let client = station.client().await;
    let _endpoint = client.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();
    let test = ax25::wire::Test {
        port: "vhf".parse::<port::Name>().unwrap(),
        source: id("KZ2X-7"),
        destination: id("W1AW"),
        via: Via::DIRECT,
        info: Bytes::from_static(b"1 loop"),
        mode: None,
    };
    let asked = tokio::spawn(async move { client.test(test).await });
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Test));
    let answer = Frame::response_u(id("KZ2X-7"), id("W1AW"), Unnumbered::Test, Final::Final);
    station.hears(&answer.with_info(Bytes::from_static(b"1 lo")));
    let tested = tokio::time::timeout(SOON, asked).await.unwrap().unwrap().unwrap();
    assert_eq!((tested.info, tested.reception), (Bytes::from_static(b"1 lo"), None));
}

#[tokio::test]
async fn the_stations_identity_neighbors_and_routes_are_set_and_read_back() {
    use urf::station::wire::{
        Configuration, Neighbor, NeighborOptions, NeighborRemove, RouteAdd, RouteRemove,
    };
    let station = station_with(true, true);
    let client = station.client().await;
    let configure = station_wire::Configure { identity: identity(), expected_generation: None };
    let control = station.control().await;
    let generation = control.configure(configure).await.unwrap();
    let in_force = Configuration { generation, identity: identity() };
    assert_eq!(client.configuration().await.unwrap(), in_force);
    assert_eq!(control.configuration().await.unwrap(), in_force);

    let vhf = "vhf".parse::<port::Name>().unwrap();
    let neighbor = Neighbor {
        port: vhf.clone(),
        address: id("N7LEM"),
        via: Via::DIRECT,
        mode: None,
        netrom: None,
        max_calls: None,
        options: NeighborOptions::default(),
    };
    control.neighbor_add(neighbor.clone()).await.unwrap();
    let neighbors = client.neighbors().await.unwrap();
    assert_eq!(neighbors.iter().map(|n| &n.neighbor).collect::<Vec<_>>(), [&neighbor]);

    let route = rose::wire::Route {
        prefix: "2043000000".parse::<X121>().unwrap(),
        digits: Bounded::new(4).unwrap(),
        neighbor: id("N7LEM"),
        port: vhf.clone(),
    };
    control.route_add(RouteAdd::Rose(route.clone())).await.unwrap();
    assert_eq!(client.routes().await.unwrap().rose, std::slice::from_ref(&route));
    let named = rose::wire::NamedNode {
        ax25: id("F6BVP-10"),
        address: "2080175526".parse::<X121>().unwrap(),
    };
    control.route_add(RouteAdd::RoseNode(named)).await.unwrap();
    assert_eq!(client.routes().await.unwrap().rose_nodes, std::slice::from_ref(&named));
    control.route_remove(RouteRemove::RoseNode(named)).await.unwrap();
    assert_eq!(client.routes().await.unwrap().rose_nodes, []);
    let remove = NeighborRemove { port: vhf.clone(), address: id("N7LEM") };
    let refused = control.neighbor_remove(remove.clone()).await.unwrap_err();
    assert_eq!(refused.reason(), Some(ErrorReason::NeighborInUse));
    control.route_remove(RouteRemove::Rose(route)).await.unwrap();
    control.neighbor_remove(remove).await.unwrap();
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
    use urf::monitor::wire::{Watch, Watched};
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

#[tokio::test]
async fn an_arngll_endpoints_groups_are_replaced_while_it_listens() {
    use protocol::arngll::FrameInfo;
    use urf::arngll::testing::ham;
    use urf::arngll::wire::{Arngll, Bind, Destination, ListenEvent, Name};
    use urf::arngll::{Address, Group};
    let station = station();
    let client = station.client().await;
    let (a, b) = (Group::Ipv4([0, 0, 1]), Group::Ipv4([0, 0, 2]));
    let (address, port) = (Address::parse("KZ2X").unwrap(), "vhf".parse::<port::Name>().unwrap());
    let name = Name { address, port, groups: vec![a], protocols: None };
    let mut endpoint = client.bind::<Arngll>(Bind { name }).await.unwrap();
    endpoint.set_groups(vec![b]).await.unwrap();
    for (group, payload) in [(a, b"to a"), (b, b"to b")] {
        let raw = FrameInfo::data(Destination::Group(group).ham_addr(), ham("N7LEM"), None)
            .to_vec(payload);
        station.switch.route_frame(VHF, &raw);
    }
    let Some(ListenEvent::Received(heard)) = soon(endpoint.next()).await else {
        panic!("a packet was sent to it");
    };
    assert_eq!(&heard.payload[..], b"to b");
}
