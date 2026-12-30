// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::packet::wire::{Bounded, Settings};

use super::*;
use crate::session::{Reader, Request, Writer};
use crate::switch::FromLink;

const SEVENS: &str = "7777777777777777777777777777777777777777777777777777777777777777777777\
                      777777777777777777777777777777777777777777777777777777777777";

struct Streaming {
    rose: super::super::Rose,
    _l: Neighbor,
    r: Neighbor,
    reader: Reader,
    _writer: Writer,
}

fn streaming_with(options: &[Setting]) -> Streaming {
    calling_with([&[Setting::Stream(true)], options].concat())
}

fn calling_with(options: Vec<Setting>) -> Streaming {
    let (mut rose, _l, r) = switching_through_n0r_with(NeighborOptions::default());
    let call = Dial { options: Settings::new(options).unwrap(), ..dial(THERE, id("VK2DOT")) };
    let (reader, _writer) = dialed(&mut rose, call);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    Streaming { rose, _l, r, reader, _writer }
}

impl Streaming {
    fn link_cuts_streams_at(&mut self, size: u32) {
        self.r.link.report_figures(crate::session::Figures {
            link: Some(carrying(false, 256, 256)),
            effective_packet_size: Bounded::new(size),
            ..crate::session::Figures::default()
        });
        self.steps(Picked::Nothing);
    }

    fn asks(&mut self, request: Request) {
        self.steps(Picked::Session((self.r.via, lci(1)), Ok(request)));
    }

    fn writes(&mut self, text: &'static str) {
        let data = Bytes::from_static(text.as_bytes());
        self.asks(Request::Data { pid: urf_protocol::ax25::Pid::NoLayer3, data });
    }

    fn steps(&mut self, picked: Picked<FromLink, super::super::Command, super::super::CallKey>) {
        let now = self.rose.now;
        assert!(self.rose.step(picked, now));
    }

    fn waits(&mut self, ms: u64) {
        self.rose.now += Duration::from_millis(ms);
        self.steps(Picked::Nothing);
    }

    fn channel_is(&self, busy: bool) {
        let mac = self.rose.switch.mac(self.r.via.port).unwrap();
        mac.hears_of_channel(crate::busy::Report::Carrier(busy), self.rose.now);
    }

    fn sent(&self) -> Vec<PacketBody> {
        self.r.heard().into_iter().map(|packet| packet.body).collect()
    }
}

#[test]
fn a_stream_call_is_cut_at_its_paclen_without_the_m_bit_and_reports_that_size() {
    let mut stream = streaming_with(&[paclen(4)]);
    stream.writes("abcdefghi");
    assert_eq!(stream.sent(), [data(0, 0, b"abcd"), data(1, 0, b"efgh"), data(2, 0, b"i")]);
    assert_eq!(stream.reader.figures().effective_packet_size, Bounded::new(4));
}

#[test]
fn a_stream_call_is_cut_at_the_size_its_link_has_fallen_to_less_the_header_and_says_so() {
    let mut stream = streaming_with(&[]);
    let size = |stream: &Streaming| stream.reader.figures().effective_packet_size;
    stream.link_cuts_streams_at(64);
    assert_eq!(size(&stream), Bounded::new(61));
    stream.writes(SEVENS);
    assert_eq!(
        stream.sent(),
        [data(0, 0, &[b'7'; 61]), data(1, 0, &[b'7'; 61]), data(2, 0, &[b'7'; 8])]
    );
    stream.link_cuts_streams_at(256);
    assert_eq!(size(&stream), Bounded::new(253));
}

#[test]
fn a_call_that_is_no_stream_is_not_cut_at_the_size_its_link_has_fallen_to() {
    let mut call = calling_with(vec![]);
    call.link_cuts_streams_at(64);
    call.writes(SEVENS);
    let lengths: Vec<usize> = call.r.heard_octets().iter().map(Vec::len).collect();
    assert_eq!(lengths, [133]);
}

#[test]
fn a_stream_call_is_not_cut_while_a_packet_waits_for_its_link() {
    let mut stream = streaming_with(&[]);
    for text in ["a", "b", "c"] {
        stream.writes(text);
    }
    assert_eq!(stream.sent(), [data(0, 0, b"a")]);
    stream.steps(Picked::Nothing);
    assert_eq!(stream.sent(), [data(1, 0, b"bc")]);
}

#[test]
fn a_stream_call_is_not_cut_while_the_channel_is_busy_and_is_when_it_clears() {
    let mut stream = streaming_with(&[]);
    stream.channel_is(true);
    stream.writes("a");
    stream.writes("b");
    assert_eq!(stream.sent(), []);
    stream.steps(Picked::Tap(FromLink::ChannelClear(stream.r.via.port)));
    assert_eq!(stream.sent(), [data(0, 0, b"ab")], "though the channel is taken again");
    stream.writes("c");
    assert_eq!(stream.sent(), []);
    stream.channel_is(false);
    stream.steps(Picked::Nothing);
    assert_eq!(stream.sent(), [data(1, 0, b"c")]);
}

#[test]
fn a_stream_calls_remainder_goes_after_its_quiet_time_and_the_thread_wakes_for_it() {
    let mut stream = streaming_with(&[]);
    let start = stream.rose.now;
    stream.writes("a");
    stream.waits(200);
    stream.writes("b");
    assert_eq!(stream.sent(), [data(0, 0, b"a")]);
    assert_eq!(stream.rose.deadline(), Some(start + Duration::from_millis(600)));
    stream.waits(400);
    assert_eq!(stream.sent(), [data(1, 0, b"b")]);
}

#[test]
fn a_stream_calls_remainder_waits_no_longer_than_t2_of_its_port() {
    let mut stream = streaming_with(&[]);
    stream.writes("a");
    stream.waits(400);
    assert_eq!(stream.sent(), [data(0, 0, b"a")]);
    stream.writes("b");
    stream.waits(400);
    stream.writes("c");
    assert_eq!(stream.sent(), []);
    stream.waits(100);
    assert_eq!(stream.sent(), [data(1, 0, b"bc")], "500 ms after b was written");
}

#[test]
fn a_flush_of_a_stream_call_sends_its_remainder() {
    let mut stream = streaming_with(&[]);
    stream.writes("a");
    stream.waits(200);
    stream.writes("b");
    assert_eq!(stream.sent(), [data(0, 0, b"a")]);
    stream.asks(Request::Flush);
    assert_eq!(stream.sent(), [data(1, 0, b"b")]);
}

#[tokio::test]
async fn a_call_answered_as_a_stream_is_cut_without_the_m_bit() {
    let (neighbored, held) = Neighbored::call_held();
    let options = Settings::new(vec![Setting::Stream(true), paclen(4)]).unwrap();
    let session = held.accept(options).await.expect("accepted");
    assert_eq!(neighbored.vk2dot.next_heard(), on(lci(1), PacketBody::CallAccepted));
    session.send(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"abcdef")).unwrap();
    assert_eq!(neighbored.vk2dot.next_heard(), on(lci(1), data(0, 0, b"abcd")));
    assert_eq!(neighbored.vk2dot.next_heard(), on(lci(1), data(1, 0, b"ef")));
}
