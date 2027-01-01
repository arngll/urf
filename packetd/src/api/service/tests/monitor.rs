// SPDX-License-Identifier: ISC

use std::time::Instant;

use urf::monitor::Hop;
use urf::monitor::wire::{
    Ax25Filter, Direction, Event, Frame as Seen, Heard, How, Kind, Observed, Station as Who, Watch,
    Watched,
};
use urf::packet::link::Reception;

use super::*;

const AFSK: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };

fn everything() -> Watch {
    Watch { watched: Watched::Both, ports: vec![], directions: vec![], ax25: None, arngll: None }
}

impl Station {
    async fn monitor(
        &self,
        client: &Client,
        watch: Watch,
    ) -> Result<Events<v1::MonitorEvent>, Status> {
        let request = from(client, v1::MonitorRequest::from(watch));
        Ok(self.service.monitor(request).await?.into_inner())
    }
}

async fn seen(events: &mut Events<v1::MonitorEvent>) -> Event {
    let event = tokio::time::timeout(SOON, events.next()).await.expect("nothing was seen");
    event.unwrap().unwrap().try_into().unwrap()
}

async fn observed(events: &mut Events<v1::MonitorEvent>) -> Observed {
    match seen(events).await {
        Event::Observed(observed) => *observed,
        other => panic!("not a frame: {other:?}"),
    }
}

fn aprs(info: &[u8]) -> Bytes {
    urf::ax25::codec::Frame::ui(id("APZ001"), id("N7LEM"), &[id("W1AW")], Pid::NoLayer3, info)
        .encode()
}

#[tokio::test]
async fn a_frame_received_is_seen_decoded_with_its_reception_and_its_source_is_heard() {
    let station = station();
    let client = station.registered().await;
    let mut events = station.monitor(&client, everything()).await.unwrap();
    let reception = Reception {
        mode: Some(AFSK),
        level: 0.25,
        noise_floor: 0.125,
        snr_db: 6.0,
        corrected: None,
    };
    let before = jiff::Timestamp::now();
    station.switch.route_frame_at(VHF, &aprs(b"!x"), Some(reception), Instant::now());
    let frame = observed(&mut events).await;
    assert!(frame.at >= before && frame.at <= jiff::Timestamp::now());
    assert_eq!((frame.port.as_ref(), frame.how), ("vhf", How::Received(Some(reception))));
    assert_eq!(frame.octets, aprs(b"!x"));
    let Seen::Ax25(ax25) = frame.frame else { panic!("not an AX.25 frame") };
    assert_eq!((ax25.frame.src, ax25.frame.dst), (id("N7LEM"), id("APZ001")));
    assert_eq!((ax25.frame.pid, &ax25.frame.info[..]), (Some(Pid::NoLayer3), &b"!x"[..]));
    let via = vec![Hop { id: id("W1AW"), repeated: false }];
    assert_eq!(ax25.frame.via, via);
    let heard = Heard { port: frame.port, at: frame.at, station: Who::Ax25(id("N7LEM")), via };
    assert_eq!(seen(&mut events).await, Event::Heard(heard));
}

#[tokio::test]
async fn a_frame_sent_is_seen_with_its_mode_and_one_that_cannot_be_read_as_undecodable() {
    let station = station();
    let client = station.registered().await;
    let mut events = station.monitor(&client, everything()).await.unwrap();
    station.sends_ui(&client, packets::packet("KZ2X-9", "QST", b"hello")).await.unwrap();
    station.gives_the_modem(&station.on_the_air().await);
    let sent = observed(&mut events).await;
    assert_eq!(sent.how, How::Transmitted(Some(AFSK)));
    assert_eq!(
        &sent.octets[..],
        b"\xA2\xA6\xA8\x40\x40\x40\xE0\x96\xB4\x64\xB0\x40\x40\x73\x03\xF0hello"
    );
    assert!(matches!(sent.frame, Seen::Ax25(seen) if seen.frame.src == id("KZ2X-9")));
    station.switch.route_frame(VHF, &[0xFF; 20]);
    let junk = observed(&mut events).await;
    assert_eq!(junk.octets, Bytes::from_static(&[0xFF; 20]));
    assert_eq!(junk.frame, Seen::Undecodable);
}

#[tokio::test]
async fn an_aprs_client_sees_only_the_ui_frames_received_on_its_port() {
    let station = station();
    let client = station.registered().await;
    let text = Ax25Filter { pids: vec![0xF0], kinds: vec![Kind::Ui], ..Ax25Filter::default() };
    let watch = Watch {
        watched: Watched::Frames,
        ports: vec!["vhf".parse::<port::Name>().unwrap()],
        directions: vec![Direction::Received],
        ax25: Some(text),
        arngll: None,
    };
    let mut events = station.monitor(&client, watch).await.unwrap();
    station.sends_ui(&client, packets::packet("KZ2X-9", "QST", b"sent")).await.unwrap();
    station.gives_the_modem(&station.on_the_air().await);
    station.switch.route_frame(UHF, &aprs(b"uhf"));
    let nodes = urf::ax25::codec::Frame::ui(id("NODES"), id("N7LEM"), &[], Pid::NetRom, b"\xFF");
    station.switch.route_frame(VHF, &nodes.encode());
    station.switch.route_frame(VHF, &aprs(b"vhf"));
    let Seen::Ax25(frame) = observed(&mut events).await.frame else { panic!("not AX.25") };
    assert_eq!(&frame.frame.info[..], b"vhf");
}

#[tokio::test]
async fn a_watcher_that_falls_behind_reads_what_it_kept_and_then_how_many_it_lost() {
    let station = station();
    let client = station.registered().await;
    let frames = Watch { watched: Watched::Frames, ..everything() };
    let mut events = station.monitor(&client, frames).await.unwrap();
    for n in 0..70_u8 {
        station.switch.route_frame(VHF, &aprs(&[n]));
    }
    for n in 0..64_u8 {
        let Seen::Ax25(frame) = observed(&mut events).await.frame else { panic!("not AX.25") };
        assert_eq!(frame.frame.info[..], [n]);
    }
    assert_eq!(seen(&mut events).await, Event::Dropped(6));
}

#[tokio::test]
async fn a_monitor_names_its_port_and_asks_for_something_and_is_for_a_registered_client() {
    let station = station();
    let client = station.registered().await;
    let nowhere = Watch { ports: vec!["hf".parse::<port::Name>().unwrap()], ..everything() };
    let refused = station.monitor(&client, nowhere).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::NoSuchPort);
    let nothing = from(&client, v1::MonitorRequest::default());
    let refused = station.service.monitor(nothing).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::Malformed);
    let unknown = Request::new(v1::MonitorRequest::from(everything()));
    let refused = station.service.monitor(unknown).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::NotRegistered);
}
