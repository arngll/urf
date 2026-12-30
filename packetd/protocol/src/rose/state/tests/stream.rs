// SPDX-License-Identifier: ISC

use super::*;

const HOLD_LIMIT: Duration = Duration::from_secs(10);

fn short() -> Params {
    Params { paclen: NonZeroUsize::new(4).unwrap(), ..Params::default() }
}

fn streaming(params: Params) -> Call {
    let (mut call, _) = connected_with(params);
    call.send_as_stream(HOLD_LIMIT);
    call
}

fn writes(call: &mut Call, now: Instant, data: &'static [u8]) {
    assert_eq!(call.write(now, Bytes::from_static(data)), Effects::default());
}

fn hears(call: &mut Call, body: PacketBody) -> Effects {
    call.on_packet(&Packet { lci: lci(1), body })
}

fn sent(effects: &Effects) -> Vec<PacketBody> {
    effects.transmit.iter().map(|packet| packet.body.clone()).collect()
}

fn frame(ns: u8, data: &'static [u8]) -> PacketBody {
    let data = Bytes::from_static(data);
    PacketBody::Data { ns: seq(ns), nr: seq(0), q: false, more: false, data }
}

fn qualified(ns: u8, data: &'static [u8]) -> PacketBody {
    let data = Bytes::from_static(data);
    PacketBody::Data { ns: seq(ns), nr: seq(0), q: true, more: false, data }
}

#[test]
fn a_stream_is_cut_at_the_paclen_without_the_m_bit_and_its_remainder_goes_after_the_quiet_time() {
    let mut call = streaming(short());
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    writes(&mut call, at(0), b"ab");
    writes(&mut call, at(1), b"cdef");
    assert_eq!(sent(&call.cut(at(1))), [frame(0, b"abcd")]);
    assert_eq!(call.next_cut(), Some(at(3)));
    assert_eq!(call.cut(at(2)), Effects::default());
    assert_eq!(sent(&call.cut(at(3))), [frame(1, b"ef")]);
    assert_eq!(call.next_cut(), None);
}

#[test]
fn a_stream_is_cut_at_what_its_link_carries_of_a_stream_when_that_is_less_than_the_paclen() {
    let octets = |n| NonZeroUsize::new(n).unwrap();
    let mut call = streaming(short());
    let now = Instant::now();
    call.fit_stream(octets(3));
    writes(&mut call, now, b"abcdefg");
    assert_eq!((call.cut_size(), call.params().paclen_in_force()), (Some(octets(3)), octets(4)));
    assert_eq!(sent(&call.cut(now)), [frame(0, b"abc"), frame(1, b"def"), frame(2, b"g")]);
    call.fit_stream(octets(1000));
    assert_eq!(call.cut_size(), Some(octets(4)));
}

#[test]
fn a_flushed_stream_sends_its_remainder_at_the_next_cut() {
    let mut call = streaming(short());
    let start = Instant::now();
    let now = start + Duration::from_secs(1);
    writes(&mut call, start, b"a");
    writes(&mut call, now, b"b");
    assert_eq!(call.cut(now), Effects::default());
    assert_eq!(call.flush(), Effects::default());
    assert_eq!(sent(&call.cut(now)), [frame(0, b"ab")]);
}

#[test]
fn a_stream_is_cut_no_further_than_the_window_and_not_while_the_far_end_is_not_ready() {
    let mut call = streaming(Params { window: Window::new(2).unwrap(), ..short() });
    let now = Instant::now();
    writes(&mut call, now, b"abcdefghijkl");
    assert_eq!((call.queued(), call.unsent()), (3, 1));
    assert_eq!(sent(&call.cut(now)), [frame(0, b"abcd"), frame(1, b"efgh")]);
    assert_eq!((call.queued(), call.next_cut()), (1, None));
    assert_eq!(sent(&hears(&mut call, PacketBody::Rnr { nr: seq(2) })), []);
    assert_eq!(call.next_cut(), None);
    assert_eq!(sent(&hears(&mut call, PacketBody::Rr { nr: seq(2) })), []);
    assert_eq!(call.next_cut(), Some(now));
    assert_eq!(sent(&call.cut(now)), [frame(2, b"ijkl")]);
}

#[test]
fn qualified_data_keeps_its_place_among_a_streams_octets_and_sends_those_ahead_of_it() {
    let mut call = streaming(short());
    let start = Instant::now();
    let now = start + Duration::from_secs(1);
    writes(&mut call, start, b"abc");
    writes(&mut call, now, b"def");
    assert_eq!(sent(&call.send(Bytes::from_static(b"Q"), true)), []);
    writes(&mut call, now, b"gh");
    let expected = [frame(0, b"abcd"), frame(1, b"ef"), qualified(2, b"Q")];
    assert_eq!(sent(&call.cut(now)), expected);
    assert_eq!(call.flush(), Effects::default());
    assert_eq!(sent(&call.cut(now)), [frame(3, b"gh")]);
}

#[test]
fn qualified_data_with_no_octets_ahead_of_it_goes_at_once() {
    let mut call = streaming(short());
    let effects = call.send(Bytes::from_static(b"Q"), true);
    assert_eq!(sent(&effects), [qualified(0, b"Q")]);
}

#[test]
fn a_reset_loses_what_a_stream_has_on_the_air_and_keeps_what_it_holds() {
    let mut call = streaming(Params { window: Window::new(1).unwrap(), ..short() });
    let now = Instant::now();
    writes(&mut call, now, b"abcdefgh");
    assert_eq!(sent(&call.cut(now)), [frame(0, b"abcd")]);
    let reset = PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 };
    assert_eq!(sent(&hears(&mut call, reset)), [PacketBody::ResetConfirmation]);
    assert_eq!(sent(&call.cut(now)), [frame(0, b"efgh")]);
}

#[test]
fn a_reset_the_session_asks_for_discards_what_a_stream_holds() {
    let mut call = streaming(short());
    let now = Instant::now();
    writes(&mut call, now, b"abcd");
    let _ = call.reset_with_partner(ResetCause::DteOriginated, 0);
    assert_eq!(call.unsent(), 0);
    let _ = hears(&mut call, PacketBody::ResetConfirmation);
    assert_eq!(call.next_cut(), None);
    writes(&mut call, now, b"efgh");
    assert_eq!(sent(&call.cut(now)), [frame(0, b"efgh")]);
}

#[test]
fn a_streams_goodbye_sends_what_it_holds_and_clears_once_it_is_acknowledged() {
    let mut call = streaming(short());
    let start = Instant::now();
    let now = start + Duration::from_secs(1);
    writes(&mut call, start, b"7");
    writes(&mut call, now, b"3");
    assert_eq!(sent(&call.goodbye(Cause::DteOriginated, 0)), []);
    assert_eq!(sent(&call.cut(now)), [frame(0, b"73")]);
    let effects = hears(&mut call, PacketBody::Rr { nr: seq(1) });
    let clear = PacketBody::ClearRequest {
        cause: Cause::DteOriginated,
        diagnostic: 0,
        facilities: Bytes::new(),
    };
    assert_eq!(sent(&effects), [clear]);
}

#[test]
fn what_is_written_to_a_stream_before_its_call_is_accepted_is_cut_once_it_is() {
    let (mut call, _) = Call::request(lci(1), asking(), short());
    call.send_as_stream(HOLD_LIMIT);
    let now = Instant::now();
    writes(&mut call, now, b"abcd");
    assert_eq!((call.next_cut(), call.cut(now)), (None, Effects::default()));
    assert_eq!(sent(&hears(&mut call, PacketBody::CallAccepted)), []);
    assert_eq!(sent(&call.cut(now)), [frame(0, b"abcd")]);
}

#[test]
fn a_stream_is_cut_to_what_its_link_carries() {
    let mut call = streaming(short());
    let now = Instant::now();
    assert_eq!(call.cut_size(), NonZeroUsize::new(4));
    let link_carries = NonZeroUsize::new(3).unwrap();
    let _ = call.retune(Params { link_carries, ..short() });
    assert_eq!(call.cut_size(), NonZeroUsize::new(3));
    writes(&mut call, now, b"abcdef");
    assert_eq!(sent(&call.cut(now)), [frame(0, b"abc"), frame(1, b"def")]);
    assert_eq!(connected().0.cut_size(), None);
}
