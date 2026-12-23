// SPDX-License-Identifier: ISC

use urf::wire::ax25::Behalf;

use super::*;
use crate::testing::addresses::repeated;

const AX25_IAMDIGI: i32 = 12;

fn with_iamdigi(mut socket: Seqpacket) -> Seqpacket {
    assert_eq!(decide(&mut socket, setsockopt(AX25_IAMDIGI, &int(1))), done(&[]));
    socket
}

fn digipeater_on_vhf() -> Hold {
    Hold { address: id("KZ2X-7"), on: Ports::One(vhf()) }
}

fn listening_as_digipeater() -> Seqpacket {
    let mut socket = with_iamdigi(bound_on_vhf());
    let holding = listener(Ports::One(vhf()), Iamdigi::On, 5);
    assert_eq!(decide(&mut socket, listen(5)), Decision::HoldAndListen(holding.clone()));
    assert_eq!(socket.bound(holding), Reply::Done { result: 0, data: Vec::new() });
    socket
}

fn through_the_listener() -> Caller {
    Caller {
        local: id("KZ2X-3"),
        via: Path::new(vec![id("G4KLX")]).unwrap(),
        behind: Path::new(vec![id("KZ2X-1"), id("KZ2X-2")]).unwrap(),
        ..caller("vhf")
    }
}

fn through(source: &str, behind: &[&str], digipeater: &str, via: &[&str]) -> Place<Ax25> {
    let via = Path::new(via.iter().map(|&callsign| id(callsign)).collect()).unwrap();
    let behind = behind.iter().map(|&callsign| id(callsign)).collect();
    let dial = Dial {
        destination: id("N0CALL"),
        ssid: None,
        via,
        port: Some(port::Name::parse("vhf").unwrap()),
        mode: None,
        options: Settings::default(),
        behalf: Some(Behalf { source: id(source), behind }),
    };
    let from = Name {
        address: id(digipeater),
        ports: Ports::One(port::Name::parse("vhf").unwrap()),
        role: Role::Digipeater,
    };
    Place { from: Origin::Held(from), dial }
}

#[test]
fn ax25_iamdigi_reads_back_as_set_at_any_time() {
    let mut socket = text();
    let read = getsockopt(SOL_AX25_LEVEL, AX25_IAMDIGI, 4);
    assert_eq!(decide(&mut socket, read.clone()), done(&[0, 0, 0, 0]));
    assert_eq!(decide(&mut socket, setsockopt(AX25_IAMDIGI, &int(5))), done(&[]));
    assert_eq!(decide(&mut socket, read.clone()), done(&[1, 0, 0, 0]));
    let mut connected = connected();
    assert_eq!(decide(&mut connected, setsockopt(AX25_IAMDIGI, &int(1))), done(&[]));
    assert_eq!(decide(&mut connected, read.clone()), done(&[1, 0, 0, 0]));
    assert_eq!(decide(&mut connected, setsockopt(AX25_IAMDIGI, &int(0))), done(&[]));
    assert_eq!(decide(&mut connected, read), done(&[0, 0, 0, 0]));
}

#[test]
fn listen_with_ax25_iamdigi_holds_the_address_bound_as_a_digipeater_on_the_sockets_ports() {
    let holding = listener(Ports::One(vhf()), Iamdigi::On, 5);
    let name = Name {
        address: id("KZ2X-7"),
        ports: Ports::One(port::Name::parse("vhf").unwrap()),
        role: Role::Digipeater,
    };
    assert_eq!(Seqpacket::name(&holding), name);
    let socket = listening_as_digipeater();
    let acceptconn = decide(&mut socket.clone(), getsockopt(SOL_SOCKET, SO_ACCEPTCONN, 4));
    assert_eq!(acceptconn, done(&[1, 0, 0, 0]));
    let mut every_port = with_iamdigi(bound("KZ2X-7", Ports::Every));
    let holding = listener(Ports::Every, Iamdigi::On, 3);
    assert_eq!(decide(&mut every_port, listen(3)), Decision::HoldAndListen(holding.clone()));
    let everywhere = Name { address: id("KZ2X-7"), ports: Ports::Every, role: Role::Digipeater };
    assert_eq!(Seqpacket::name(&holding), everywhere);
}

#[test]
fn listen_without_ax25_iamdigi_holds_the_station_name_as_before() {
    let mut socket = with_iamdigi(bound_on_vhf());
    assert_eq!(decide(&mut socket, setsockopt(AX25_IAMDIGI, &int(0))), done(&[]));
    let station = listener(Ports::One(vhf()), Iamdigi::Off, 5);
    assert_eq!(decide(&mut socket, listen(5)), Decision::HoldAndListen(station.clone()));
    let name = Name {
        address: id("KZ2X-7"),
        ports: Ports::One(port::Name::parse("vhf").unwrap()),
        role: Role::Station,
    };
    assert_eq!(Seqpacket::name(&station), name);
}

#[test]
fn a_call_through_a_digipeater_listener_gives_the_caller_by_the_path_back_marked_up_to_it() {
    let listener = listening_as_digipeater();
    let CallDecision::Answer(answer) =
        listener.decide_call(&through_the_listener(), 0, &interfaces())
    else {
        panic!("the call was refused");
    };
    let Answer { mut socket, caller, settings } = *answer;
    let peer = sockaddr_ax25(
        N0CALL_WRITTEN,
        4,
        &[
            repeated(KZ2X_1_WRITTEN),
            repeated(KZ2X_2_WRITTEN),
            repeated(KZ2X_7_WRITTEN),
            G4KLX_WRITTEN,
        ],
    );
    assert_eq!(caller, peer);
    assert_eq!(settings, Settings::new(vec![Setting::Pid(ClientPid::TEXT)]).unwrap());
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&peer));
    let called = sockaddr_ax25([0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x66], 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&called));
    let iamdigi = decide(&mut socket, getsockopt(SOL_AX25_LEVEL, AX25_IAMDIGI, 4));
    assert_eq!(iamdigi, done(&[1, 0, 0, 0]));
    let expected = "000000000000002a ax0 KZ2X-3* N0CALL-0,KZ2X-1*,KZ2X-2*,KZ2X-7*,G4KLX-0 3 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

#[test]
fn a_call_to_a_station_listener_gives_the_caller_by_the_path_back_unmarked() {
    let listener = listening(Ports::One(vhf()), 5);
    let Answer { caller, .. } = answered(&listener, "vhf");
    assert_eq!(caller, sockaddr_ax25(N0CALL_WRITTEN, 1, &[G4KLX_WRITTEN]));
}

#[test]
fn ax25_iamdigi_set_on_a_listening_socket_holds_the_address_as_a_digipeater_and_listens_there() {
    let mut socket = listening(Ports::One(vhf()), 5);
    let as_digipeater = listener(Ports::One(vhf()), Iamdigi::On, 5);
    let set = decide(&mut socket, setsockopt(AX25_IAMDIGI, &int(1)));
    assert_eq!(set, Decision::HoldAndListen(as_digipeater.clone()));
    let read = getsockopt(SOL_AX25_LEVEL, AX25_IAMDIGI, 4);
    assert_eq!(decide(&mut socket, read.clone()), done(&[0, 0, 0, 0]));
    assert_eq!(socket.bound(as_digipeater), Reply::Done { result: 0, data: Vec::new() });
    assert_eq!(decide(&mut socket, read), done(&[1, 0, 0, 0]));
    assert_eq!(socket, listening_as_digipeater());
}

#[test]
fn ax25_iamdigi_cleared_on_a_listening_socket_holds_the_station_name_and_listens_there() {
    let mut socket = listening_as_digipeater();
    let as_station = listener(Ports::One(vhf()), Iamdigi::Off, 5);
    let cleared = decide(&mut socket, setsockopt(AX25_IAMDIGI, &int(0)));
    assert_eq!(cleared, Decision::HoldAndListen(as_station.clone()));
    assert_eq!(socket.bound(as_station), Reply::Done { result: 0, data: Vec::new() });
    assert_eq!(socket, listening(Ports::One(vhf()), 5));
}

#[test]
fn ax25_iamdigi_given_the_value_a_listening_socket_has_changes_nothing() {
    let mut station = listening(Ports::One(vhf()), 5);
    assert_eq!(decide(&mut station, setsockopt(AX25_IAMDIGI, &int(0))), done(&[]));
    assert_eq!(station, listening(Ports::One(vhf()), 5));
    let mut digipeater = listening_as_digipeater();
    assert_eq!(decide(&mut digipeater, setsockopt(AX25_IAMDIGI, &int(1))), done(&[]));
    assert_eq!(digipeater, listening_as_digipeater());
}

#[test]
fn connect_with_ax25_iamdigi_places_the_call_through_the_last_digipeater_marked_for_the_socket() {
    let mut socket = with_iamdigi(bound_on_vhf());
    let path = sockaddr_ax25(N0CALL, 3, &[repeated(KZ2X_2), repeated(KZ2X_1), G4KLX]);
    let expected = through("KZ2X-7", &["KZ2X-2"], "KZ2X-1", &["G4KLX"]);
    assert_eq!(decide(&mut socket, connect(path.clone())), Decision::Place(expected));
    socket.connected(Asker::Waiting);
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&path));
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(decide(&mut socket, Call::GetSockName), done(&name));
    let expected = "000000000000002a ax0 KZ2X-7* N0CALL-0,KZ2X-2*,KZ2X-1*,G4KLX-0 3 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

#[test]
fn connect_with_ax25_iamdigi_goes_behind_every_digipeater_before_the_last_one_marked() {
    let mut socket = with_iamdigi(bound_on_vhf());
    let path = sockaddr_ax25(N0CALL, 2, &[KZ2X_2, repeated(KZ2X_1)]);
    let expected = through("KZ2X-7", &["KZ2X-2"], "KZ2X-1", &[]);
    assert_eq!(decide(&mut socket, connect(path.clone())), Decision::Place(expected));
    socket.connected(Asker::Waiting);
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&path));
}

#[test]
fn connect_with_ax25_iamdigi_and_its_only_digipeater_marked_has_none_behind_it() {
    let mut socket = with_iamdigi(bound_on_vhf());
    let path = sockaddr_ax25(N0CALL, 1, &[repeated(KZ2X_1)]);
    let expected = through("KZ2X-7", &[], "KZ2X-1", &[]);
    assert_eq!(decide(&mut socket, connect(path)), Decision::Place(expected));
}

#[test]
fn connect_with_ax25_iamdigi_and_no_digipeater_marked_is_an_ordinary_call() {
    let mut socket = with_iamdigi(bound_on_vhf());
    assert_eq!(decide(&mut socket, connect(to_n0call())), placing(Vec::new()));
}

#[test]
fn connect_without_ax25_iamdigi_ignores_the_marks_and_getpeername_gives_them_back() {
    let mut socket = bound_on_vhf();
    let path = sockaddr_ax25(N0CALL, 1, &[repeated(G4KLX)]);
    assert_eq!(decide(&mut socket, connect(path.clone())), placing(Vec::new()));
    socket.connected(Asker::Waiting);
    assert_eq!(decide(&mut socket, Call::GetPeerName), done(&path));
    let expected = "000000000000002a ax0 KZ2X-7 N0CALL-0,G4KLX-0 3 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 4711\n";
    assert_eq!(line_of(&socket, None).as_deref(), Some(expected));
}

#[test]
fn connect_through_a_digipeater_carries_the_options_set_but_no_pid() {
    let mut socket = with_iamdigi(bound_on_vhf());
    assert_eq!(decide(&mut socket, setsockopt(2, &int(5))), done(&[]));
    let path = sockaddr_ax25(N0CALL, 1, &[repeated(KZ2X_1)]);
    let mut expected = through("KZ2X-7", &[], "KZ2X-1", &[]);
    expected.dial.options = Settings::new(vec![Setting::T1(Duration::from_secs(5))]).unwrap();
    assert_eq!(decide(&mut socket, connect(path)), Decision::Place(expected));
}

#[test]
fn connect_through_a_digipeater_carries_a_timer_no_longer_than_packetd_allows() {
    let mut socket = with_iamdigi(bound_on_vhf());
    assert_eq!(decide(&mut socket, setsockopt(AX25_T1, &int(301))), done(&[]));
    let path = sockaddr_ax25(N0CALL, 1, &[repeated(KZ2X_1)]);
    let mut expected = through("KZ2X-7", &[], "KZ2X-1", &[]);
    expected.dial.options = Settings::new(vec![Setting::T1(Duration::from_secs(300))]).unwrap();
    assert_eq!(decide(&mut socket, connect(path)), Decision::Place(expected));
}

#[test]
fn connect_through_a_digipeater_from_a_socket_of_another_protocol_is_einval() {
    let mut socket = Seqpacket::new(ClientPid::try_from(0x06).unwrap());
    socket.bound(Holding::Station(digipeater_on_vhf()));
    let mut socket = with_iamdigi(socket);
    let path = sockaddr_ax25(N0CALL, 1, &[repeated(KZ2X_1)]);
    assert_eq!(decide(&mut socket, connect(path)), refused(Errno::INVAL));
}
