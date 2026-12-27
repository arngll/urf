// SPDX-License-Identifier: ISC

use std::path::Path;

use bytes::Bytes;
use packet_api::v1;
use rax25_testkit::program::Linking;
use urf::ax25::wire::{Caller, ClientPid, Path as Digipeaters, Version};
use urf::packet::link::{Link, Medium};
use urf::port;
use urf::station::testing::id;

use crate::lsockemud::programs::answers::hello_answered;
use crate::lsockemud::programs::calls::{Station, answered, established, text, until};

const LISTENING: &str = "socket: descriptor EDOM\n\
                         setsockopt(SOL_AX25, AX25_IAMDIGI, 1): 0 EDOM\n\
                         getsockopt(SOL_AX25, AX25_IAMDIGI): 0 EDOM\n\
                         \x20 1\n\
                         bind: 0 EDOM\n\
                         listen: 0 EDOM\n";

const PATH_BACK: &str = "  length: 72\n\
                         \x20 N0CALL via KZ2X-1* via KZ2X-7* via G4KLX\n";

fn through_kz2x_7() -> Caller {
    Caller {
        remote: id("N0CALL"),
        local: id("KZ2X-3"),
        via: Digipeaters::new(vec![id("G4KLX")]).unwrap(),
        link: Link {
            port: "vhf".parse::<port::Name>().unwrap(),
            medium: Medium::Wire,
            bit_rate: 1200,
            largest_frame: 330,
        },
        version: Some(Version::V2_0),
        rides_link: false,
        pid: ClientPid::TEXT,
        behind: Digipeaters::new(vec![id("KZ2X-1")]).unwrap(),
    }
}

fn address(callsign: &str, ssid: u32) -> v1::ax25::Address {
    v1::ax25::Address { callsign: callsign.to_owned(), ssid }
}

fn digipeater_bound(ssid: u32) -> v1::BindRequest {
    let name = v1::ax25::Name {
        station: Some(v1::ax25::Pattern { callsign: "KZ2X".to_owned(), ssid: Some(ssid) }),
        ports: vec!["vhf".to_owned()],
        pids: Vec::new(),
        peers: Vec::new(),
        digipeater: true,
        calls_only: false,
    };
    let bind = v1::ax25::Bind { name: Some(name), backlog: None, answer_time: None };
    v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Ax25(bind)) }
}

#[test]
fn a_server_with_ax25_iamdigi_accepts_a_call_through_its_address_and_learns_the_path_back() {
    let station = Station::start(Some(established()));
    let mut program = station.run(Linking::Linked, &[Path::new("digipeater-answer")]);
    program.printed(LISTENING);
    assert_eq!(station.recorder.binds()[1..], [digipeater_bound(7)]);
    station.recorder.rings(1, through_kz2x_7());
    until(|| station.recorder.answers().len() == 1);
    hello_answered(&station);
    let expected = format!(
        "{LISTENING}\
         poll: 1 EDOM\n\
         \x20 revents: POLLIN\n\
         accept: descriptor EDOM\n\
         {PATH_BACK}\
         getsockname: 0 EDOM\n\
         \x20 length: 72\n\
         \x20 KZ2X-3 via KZ2X-1\n\
         getpeername: 0 EDOM\n\
         {PATH_BACK}\
         read: 6 EDOM\n\
         \x20 | hello\n\
         write: 8 EDOM\n\
         close: 0 EDOM\n\
         close: 0 EDOM\n"
    );
    assert_eq!(program.output(), expected);
    let ringing =
        Some(v1::ax25::Ringing { descriptor: Bytes::from_static(&[b'r', 0, 0, 0, 0, 0, 0, 0, 5]) });
    let answer = v1::ax25::Answer { ringing, options: text() };
    let answered_as_text =
        v1::AnswerRequest { protocol: Some(v1::answer_request::Protocol::Ax25(answer)) };
    assert_eq!(station.recorder.answers(), vec![answered_as_text]);
}

#[test]
fn a_client_with_ax25_iamdigi_calls_through_the_last_digipeater_marked_for_the_address_bound() {
    let station = Station::start(Some(established()));
    let program = station.run(Linking::Linked, &[Path::new("digipeated-call")]);
    answered(&station.recorder);
    let expected = "socket: descriptor EDOM\n\
                    setsockopt(SOL_AX25, AX25_IAMDIGI, 1): 0 EDOM\n\
                    getsockopt(SOL_AX25, AX25_IAMDIGI): 0 EDOM\n\
                    \x20 1\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    getsockname: 0 EDOM\n\
                    \x20 length: 72\n\
                    \x20 KZ2X-7 via KZ2X-1\n\
                    getpeername: 0 EDOM\n\
                    \x20 length: 72\n\
                    \x20 N0CALL via KZ2X-2* via KZ2X-1* via G4KLX\n\
                    write: 6 EDOM\n\
                    read: 8 EDOM\n\
                    \x20 | welcome\n\
                    close: 0 EDOM\n";
    assert_eq!(program.output(), expected);
    assert_eq!(station.recorder.binds()[1..], [digipeater_bound(1)]);
    let dial = v1::ax25::Dial {
        destination: Some(address("N0CALL", 0)),
        ssid: None,
        via: vec![address("G4KLX", 0)],
        port: Some("vhf".to_owned()),
        mode: None,
        options: Vec::new(),
        source: Some(address("KZ2X", 7)),
        behind: vec![address("KZ2X", 2)],
    };
    let descriptor = Bytes::from_static(&[b'e', 0, 0, 0, 0, 0, 0, 0, 3]);
    let endpoint = Some(v1::ax25::Endpoint { descriptor });
    let placed = v1::ax25::ConnectRequest { endpoint, dial: Some(dial) };
    assert_eq!(station.recorder.connects(), vec![placed]);
}
