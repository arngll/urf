// SPDX-License-Identifier: ISC

use super::*;
use protocol::paclen::Tally;

const CUT_AT: NonZeroU16 = NonZeroU16::new(8).unwrap();

struct StreamLink {
    lt: LinkThread,
    frame_tx: FrameTx,
    port_rx: crossbeam_channel::Receiver<crate::port::Leaving>,
    stream: session::Session,
    came_up: Instant,
}

impl StreamLink {
    fn speaking(params: &LinkParams) -> Self {
        Self::on_a_port_that_lost(Tally::default(), LinkParams { paclen: CUT_AT.into(), ..*params })
    }

    fn cut_between(floor: u16, ceiling: u16) -> Self {
        Self::on_a_port_that_lost(Tally::default(), ranged(floor, ceiling))
    }

    fn on_a_port_that_lost(tally: Tally, params: LinkParams) -> Self {
        let (floor, paclen) = (params.paclen.floor().get(), params.paclen.ceiling().get());
        let now = Instant::now();
        let (mut lt, frame_tx, port_rx, _mgmt_rx) =
            link_thread_on(called_by_n7lem(params), now, |mac| {
                let mac = mac.with_paclen_range(floor, paclen);
                mac.tally(tally, 20);
                mac
            });
        let (attachment, mut stream) = session::attach();
        lt.attach(attachment.carrying(Carries::Stream), None);
        deliver(&mut lt, &frame_tx, &sabm_frame());
        assert!(is_ua(sent(&port_rx, "the UA").control()));
        assert_eq!(rest(&mut stream), [up_with(session::Effective { paclen, ..v20() })]);
        Self { lt, frame_tx, port_rx, stream, came_up: Instant::now() }
    }

    fn up() -> Self {
        Self::speaking(&test_link_params())
    }

    fn at(&self, ms: u64) -> Instant {
        self.came_up + Duration::from_millis(ms)
    }

    fn steps(&mut self, ms: u64) {
        let at = self.at(ms);
        stepped(&mut self.lt, at);
    }

    fn writes(&mut self, data: &'static str, ms: u64) {
        self.stream.send(Pid::NoLayer3, Bytes::from_static(data.as_bytes())).unwrap();
        self.steps(ms);
    }

    fn asks(&mut self, request: session::Request, ms: u64) {
        self.stream.try_ask(request).expect("room for the request");
        self.steps(ms);
    }

    fn wakes(&mut self, woke: Woke, ms: u64) {
        let at = self.at(ms);
        assert!(self.lt.step(woke, at));
    }

    fn hears(&mut self, frame: &Frame, ms: u64) {
        let at = self.at(ms);
        hear_at(&mut self.lt, &self.frame_tx, frame, at);
    }

    fn sent(&self) -> Vec<(Pid, Bytes)> {
        i_frames_of(&self.port_rx)
    }

    fn writes_sevens(&mut self, count: usize) {
        self.stream.send(Pid::NoLayer3, Bytes::from(vec![b'7'; count])).unwrap();
        self.steps(0);
    }

    fn lengths_sent(&self) -> Vec<usize> {
        self.sent().iter().map(|(_, data)| data.len()).collect()
    }

    fn size(&self) -> Option<u32> {
        self.stream.figures().effective_packet_size.map(Bounded::get)
    }

    fn joined_by(&mut self, end: session::Attachment) {
        self.lt.serve(switch::Served::Circuit(ip(), end, None));
    }

    fn hangs_up_and_is_followed(&mut self, carries: Carries, ms: u64) {
        self.stream.disconnect().unwrap();
        self.steps(ms);
        let (attachment, follower) = session::attach();
        self.lt.attach(attachment.carrying(carries), None);
        self.stream = follower;
        self.wakes(Woke::Timeout, ms);
    }
}

fn ranged(floor: u16, ceiling: u16) -> LinkParams {
    let [floor, ceiling] = [floor, ceiling].map(|size| NonZeroU16::new(size).unwrap());
    LinkParams { paclen: Range::new(floor, ceiling).unwrap(), ..test_link_params() }
}

fn under_ip(piece: &'static str) -> (Pid, Bytes) {
    (ip().into(), Bytes::from_static(piece.as_bytes()))
}

#[test]
fn what_a_stream_writes_goes_in_frames_of_the_paclen_and_a_shorter_last_one() {
    let mut link = StreamLink::up();
    link.writes("abcdefghijklmnopqrst", 0);
    assert_eq!(link.sent(), text(&["abcdefgh", "ijklmnop", "qrst"]));
}

#[test]
fn writes_close_together_wait_for_twice_their_interval_and_go_in_one_frame() {
    let mut link = StreamLink::up();
    link.writes("ab", 0);
    assert_eq!(link.sent(), text(&["ab"]));
    link.writes("cd", 100);
    assert_eq!(link.lt.deadline(), Some(link.at(300)));
    link.writes("ef", 200);
    assert_eq!(link.lt.deadline(), Some(link.at(400)));
    link.wakes(Woke::Timeout, 399);
    assert_eq!(link.sent(), []);
    link.wakes(Woke::Timeout, 400);
    assert_eq!(link.sent(), text(&["cdef"]));
}

#[test]
fn a_remainder_waits_no_longer_than_t2_while_a_little_is_always_being_written() {
    let mut link = StreamLink::up();
    let t2 = Setting::T2(Duration::from_millis(300));
    assert_eq!(answered(&mut link.lt, Ask::Set(t2.clone())), Some(t2));
    for (data, ms) in [("a", 0), ("b", 100), ("c", 200), ("d", 300)] {
        link.writes(data, ms);
    }
    assert_eq!(link.sent(), text(&["a"]));
    link.writes("e", 400);
    assert_eq!(link.sent(), text(&["bcde"]));
}

#[test]
fn a_flush_sends_what_was_written_before_it_at_once() {
    let mut link = StreamLink::up();
    link.writes("ab", 0);
    link.writes("cd", 100);
    assert_eq!(link.sent(), text(&["ab"]));
    link.asks(session::Request::Flush, 100);
    assert_eq!(link.sent(), text(&["cd"]));
}

#[test]
fn a_stream_is_cut_when_the_channel_clears_and_not_before() {
    let mut link = StreamLink::up();
    link.lt.carrier(true, link.at(0));
    link.writes("abcdef", 10);
    link.writes("ghij", 20);
    link.wakes(Woke::Timeout, 900);
    assert_eq!(link.sent(), []);
    link.lt.carrier(false, link.at(1000));
    link.wakes(Woke::ChannelClear, 1000);
    assert_eq!(link.sent(), text(&["abcdefgh", "ij"]));
}

#[test]
fn a_channel_that_cleared_is_a_chance_though_another_link_has_already_taken_it() {
    let mut link = StreamLink::up();
    link.lt.carrier(true, link.at(0));
    link.writes("abcdef", 10);
    link.lt.carrier(false, link.at(1000));
    link.lt.carrier(true, link.at(1000));
    link.wakes(Woke::ChannelClear, 1001);
    assert_eq!(link.sent(), text(&["abcdef"]));
}

#[test]
fn one_chance_fills_the_window_and_an_acknowledgment_is_another() {
    let mut link = StreamLink::up();
    link.writes("11111111222222223333333344444444555555556666", 0);
    assert_eq!(link.sent(), text(&["11111111", "22222222", "33333333", "44444444"]));
    link.hears(&peer_says(SupervisoryKind::Rr, 1), 100);
    assert_eq!(link.sent(), text(&["55555555"]));
    link.hears(&peer_says(SupervisoryKind::Rr, 5), 200);
    assert_eq!(link.sent(), text(&["6666"]));
}

#[test]
fn what_is_written_while_the_peer_is_busy_is_cut_when_it_is_ready() {
    let mut link = StreamLink::up();
    link.hears(&peer_says(SupervisoryKind::Rnr, 0), 0);
    for (data, ms) in [("ab", 10), ("cd", 20), ("ef", 30)] {
        link.writes(data, ms);
    }
    link.wakes(Woke::Timeout, 2000);
    assert_eq!(link.sent(), []);
    link.hears(&peer_says(SupervisoryKind::Rr, 0), 2100);
    assert_eq!(link.sent(), text(&["abcdef"]));
}

#[test]
fn a_stream_is_read_only_until_it_holds_a_window_of_full_frames() {
    let mut link = StreamLink::up();
    link.hears(&peer_says(SupervisoryKind::Rnr, 0), 0);
    for _ in 0..6 {
        link.stream.send(Pid::NoLayer3, Bytes::from_static(b"12345678")).unwrap();
    }
    stepped(&mut link.lt, link.came_up);
    let figures = link.stream.figures();
    assert_eq!((figures.taken, figures.sending.unsent), (4, 4));
}

#[test]
fn a_dama_slave_cuts_a_stream_when_it_is_polled() {
    let params = LinkParams { dama_slave: Some(SLAVE), ..test_link_params() };
    let mut link = StreamLink::speaking(&params);
    let from_master = from_master(&link.lt);
    link.hears(&masters_poll(0), 0);
    assert!(matches!(from_master.try_recv(), Ok(dama::Report::MasterSpeaks)));
    assert_eq!(turn(&from_master).1, []);

    link.writes("abcdef", 10);
    link.writes("ghi", 20);
    link.wakes(Woke::ChannelClear, 30);
    link.wakes(Woke::Timeout, 900);
    link.writes("jkl", 910);
    assert!(from_master.is_empty() && link.port_rx.is_empty());

    link.hears(&masters_poll(0), 1000);
    let data: Vec<Bytes> = turn(&from_master).1.iter().map(|frame| frame.info().clone()).collect();
    assert_eq!(data, [&b"abcdefgh"[..], b"ijkl"]);
}

#[test]
fn a_dama_slave_cuts_a_stream_when_another_link_on_its_port_is_polled() {
    let params = LinkParams { dama_slave: Some(SLAVE), ..test_link_params() };
    let mut link = StreamLink::speaking(&params);
    let from_master = from_master(&link.lt);
    link.hears(&masters_poll(0), 0);
    assert!(matches!(from_master.try_recv(), Ok(dama::Report::MasterSpeaks)));
    assert_eq!(turn(&from_master).1, []);

    link.writes("abc", 10);
    link.wakes(Woke::Polled(Ok(())), 1000);
    let data: Vec<Bytes> = turn(&from_master).1.iter().map(|frame| frame.info().clone()).collect();
    assert_eq!(data, [&b"abc"[..]]);
}

#[test]
fn a_stream_and_the_packets_of_others_take_turns_at_the_window() {
    let mut link = StreamLink::up();
    let (attachment, circuit) = session::attach();
    link.joined_by(attachment);
    link.writes("11111111222222223333333344444444555555556666666677777777", 0);
    assert_eq!(link.sent().len(), WINDOW);
    for packet in ["one", "two"] {
        circuit.send(ip().into(), Bytes::from_static(packet.as_bytes())).unwrap();
    }
    link.steps(10);
    let mut sent = Vec::new();
    for nr in [1, 2, 3, 4] {
        link.hears(&peer_says(SupervisoryKind::Rr, nr), 100);
        link.steps(100);
        sent.extend(link.sent());
    }
    let [fifth, sixth] = ["55555555", "66666666"].map(|cut| text(&[cut])[0].clone());
    assert_eq!(sent, [under_ip("one"), fifth, under_ip("two"), sixth]);
}

#[test]
fn a_stream_cuts_nothing_between_the_segments_of_a_packet() {
    let params = LinkParams { segment_unnegotiated: true, ..test_link_params() };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
    let (attachment, stream) = session::attach();
    lt.attach(attachment.carrying(Carries::Stream), None);
    deliver(&mut lt, &frame_tx, &sabm_frame());
    let (attachment, circuit) = session::attach();
    lt.serve(switch::Served::Circuit(ip(), attachment, None));
    circuit.send(ip().into(), counted_lines(1200)).unwrap();
    stepped(&mut lt, Instant::now());
    stream.send(Pid::NoLayer3, Bytes::from_static(b"hello")).unwrap();
    stepped(&mut lt, Instant::now());
    let pids = |frames: Vec<(Pid, Bytes)>| frames.iter().map(|&(pid, _)| pid).collect::<Vec<_>>();
    assert_eq!(pids(i_frames_of(&port_rx)), [Pid::SegmentationFragment; WINDOW]);

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(pids(i_frames_of(&port_rx)), [Pid::SegmentationFragment]);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 2));
    assert_eq!(i_frames_of(&port_rx), text(&["hello"]));
}

struct Compressing {
    lt: LinkThread,
    frame_tx: FrameTx,
    port_rx: crossbeam_channel::Receiver<crate::port::Leaving>,
    stream: session::Session,
    modulus: Modulus,
}

impl Compressing {
    fn at(modulus: Modulus) -> Self {
        let (mut lt, frame_tx, port_rx, stream) = connected_at(modulus, true);
        assert_eq!(answered(&mut lt, Ask::Set(Setting::Stream(true))), None);
        Self { lt, frame_tx, port_rx, stream, modulus }
    }

    fn writes(&mut self, data: &Bytes, at: Instant) {
        self.stream.send(Pid::NoLayer3, data.clone()).unwrap();
        stepped(&mut self.lt, at);
    }

    fn hears(&mut self, kind: SupervisoryKind, nr: u8, at: Instant) {
        hear_at(&mut self.lt, &self.frame_tx, &peer_says(kind, nr), at);
    }

    fn sent(&self) -> Vec<(Pid, Bytes)> {
        i_frames(&self.port_rx, self.modulus)
    }
}

fn inflated(frames: Vec<(Pid, Bytes)>) -> Vec<u8> {
    let mut compression = CompressSession::new();
    let mut text = Vec::new();
    for (pid, data) in frames {
        match compression.decompress_inbound(pid, data) {
            DecompressResult::Data(data) | DecompressResult::Decompressed(_, data) => {
                text.extend_from_slice(&data);
            }
            DecompressResult::Accumulating => {}
            other => panic!("{other:?}"),
        }
    }
    text
}

#[test]
fn a_stream_goes_in_one_compressed_batch_on_a_link_that_compresses() {
    for modulus in [Modulus::Mod8, Modulus::Mod128] {
        let mut link = Compressing::at(modulus);
        let data = counted_lines(600);
        link.writes(&data, Instant::now());
        let batch = compressed_batch(&data);
        assert_eq!(batch.len(), 2);
        assert_eq!(link.sent(), batch);
    }
}

#[test]
fn a_stream_that_does_not_compress_goes_plain_and_unsegmented_on_a_link_that_compresses() {
    let mut link = Compressing::at(Modulus::Mod128);
    let data: Bytes = (0..=255).chain((0..44).rev()).collect();
    link.writes(&data, Instant::now());
    assert_eq!(
        link.sent(),
        [(Pid::NoLayer3, data.slice(..256)), (Pid::NoLayer3, data.slice(256..))]
    );
}

#[test]
fn what_a_stream_wrote_while_the_peer_was_busy_is_compressed_together_and_each_write_counted() {
    let mut link = Compressing::at(Modulus::Mod8);
    let now = Instant::now();
    link.hears(SupervisoryKind::Rnr, 0, now);
    let data = counted_lines(600);
    for write in writes(&data, 200) {
        link.writes(&write, now);
    }
    assert_eq!(link.sent(), []);
    link.hears(SupervisoryKind::Rr, 0, now + Duration::from_secs(2));
    assert_eq!(link.sent(), compressed_batch(&data));
    let counted = |link: &Compressing| {
        let figures = link.stream.figures();
        (figures.taken, figures.acknowledged, figures.sending.unsent)
    };
    assert_eq!(counted(&link), (3, 0, 0));
    link.hears(SupervisoryKind::Rr, 1, now + Duration::from_secs(3));
    assert_eq!(counted(&link), (3, 0, 0));
    link.hears(SupervisoryKind::Rr, 2, now + Duration::from_secs(4));
    assert_eq!(counted(&link), (3, 3, 0));
}

#[test]
fn a_batch_of_a_stream_takes_nothing_written_after_the_remainder_the_stream_still_holds() {
    let mut link = Compressing::at(Modulus::Mod8);
    let began = Instant::now();
    let at = |ms| began + Duration::from_millis(ms);
    link.hears(SupervisoryKind::Rnr, 0, at(0));
    let data = counted_lines(1320);
    for (write, ms) in writes(&data, 220).iter().zip([0, 100, 200, 300, 400, 410]) {
        link.writes(write, at(ms));
    }
    assert_eq!(link.stream.figures().taken, 5);
    link.hears(SupervisoryKind::Rr, 0, at(450));
    let first = compressed_batch(&data[..1024]);
    assert_eq!(link.sent(), first);
    link.hears(SupervisoryKind::Rr, u8::try_from(first.len()).unwrap(), at(2000));
    stepped(&mut link.lt, at(2000));
    assert!(link.lt.step(Woke::Timeout, at(3000)));
    assert_eq!(inflated(link.sent()), data[1024..]);
}

#[test]
fn a_stream_on_a_circuit_that_names_a_pid_goes_under_it() {
    let mut link = StreamLink::up();
    let (attachment, circuit) = session::attach();
    link.joined_by(attachment.carrying(Carries::Stream));
    circuit.send(ip().into(), Bytes::from_static(b"0123456789")).unwrap();
    link.steps(0);
    assert_eq!(link.sent(), [under_ip("01234567"), under_ip("89")]);
}

#[test]
fn what_a_new_link_sends_again_of_a_stream_is_cut_again_with_what_followed_it() {
    let mut link = StreamLink::up();
    let (attachment, circuit) = session::attach();
    link.joined_by(attachment.carrying(Carries::Stream));
    circuit.send(ip().into(), Bytes::from_static(b"0123456789")).unwrap();
    link.steps(0);
    link.hears(&peer_says(SupervisoryKind::Rnr, 1), 100);
    circuit.send(ip().into(), Bytes::from_static(b"ab")).unwrap();
    link.steps(110);
    assert_eq!(link.sent(), [under_ip("01234567"), under_ip("89")]);

    link.hears(&sabm_frame(), 200);
    assert_eq!(link.sent(), [under_ip("89ab")]);
    link.hears(&peer_says(SupervisoryKind::Rr, 1), 300);
    let figures = circuit.figures();
    assert_eq!((figures.taken, figures.acknowledged, figures.sending.unsent), (2, 2, 0));
}

#[test]
fn a_text_stream_loses_what_was_on_the_air_when_the_link_starts_over_and_keeps_the_rest() {
    let mut link = StreamLink::up();
    link.writes("ab", 0);
    assert_eq!(link.sent(), text(&["ab"]));
    link.hears(&peer_says(SupervisoryKind::Rnr, 0), 100);
    link.writes("cd", 110);
    link.hears(&sabm_frame(), 5000);
    assert_eq!(link.sent(), text(&["cd"]));
    assert_eq!(rest(&mut link.stream), [Received::Reset(Reset::Remote)]);
}

#[test]
fn a_streams_writes_are_counted_when_their_last_octet_is_acknowledged() {
    let mut link = StreamLink::up();
    link.hears(&peer_says(SupervisoryKind::Rnr, 0), 0);
    for (data, ms) in [("abc", 10), ("def", 20), ("ghijk", 30)] {
        link.writes(data, ms);
    }
    let counted = |link: &StreamLink| {
        let figures = link.stream.figures();
        (figures.taken, figures.acknowledged, figures.sending.unsent)
    };
    assert_eq!(counted(&link), (3, 0, 3));
    link.hears(&peer_says(SupervisoryKind::Rr, 0), 1000);
    assert_eq!(link.sent(), text(&["abcdefgh", "ijk"]));
    assert_eq!(counted(&link), (3, 0, 0));
    link.hears(&peer_says(SupervisoryKind::Rr, 1), 1100);
    assert_eq!(counted(&link), (3, 2, 0));
    link.hears(&peer_says(SupervisoryKind::Rr, 2), 1200);
    assert_eq!(counted(&link), (3, 3, 0));
}

#[test]
fn a_stream_that_disconnects_sends_its_remainder_at_once_and_then_the_link_goes() {
    let mut link = StreamLink::up();
    link.writes("ab", 0);
    link.writes("cd", 100);
    assert_eq!(link.sent(), text(&["ab"]));
    link.asks(session::Request::Disconnect(None), 100);
    assert_eq!(link.sent(), text(&["cd"]));
    link.hears(&peer_says(SupervisoryKind::Rr, 1), 200);
    assert_eq!(controls(&link.port_rx), []);
    link.hears(&peer_says(SupervisoryKind::Rr, 2), 300);
    assert!(matches!(controls(&link.port_rx)[..], [control] if is_disc(&control)));
}

#[test]
fn a_session_that_follows_a_stream_still_holding_octets_counts_from_none_and_writes_after_it() {
    let mut link = StreamLink::up();
    link.writes("ab", 0);
    link.hears(&peer_says(SupervisoryKind::Rnr, 1), 10);
    link.writes("cdefghijkl", 20);
    assert_eq!(link.sent(), text(&["ab"]));
    assert_eq!(counts(&link.stream), (2, 1, 0));

    link.hangs_up_and_is_followed(Carries::default(), 30);
    assert_eq!(counts(&link.stream), (0, 0, 0));
    link.writes("new", 40);
    assert_eq!(link.sent(), []);
    link.hears(&peer_says(SupervisoryKind::Rr, 1), 50);
    assert_eq!(link.sent(), text(&["cdefghij", "kl", "new"]));
    link.hears(&peer_says(SupervisoryKind::Rr, 3), 60);
    assert_eq!(counts(&link.stream), (1, 0, 0));
    link.hears(&peer_says(SupervisoryKind::Rr, 4), 70);
    assert_eq!(counts(&link.stream), (1, 1, 0));
}

#[test]
fn a_stream_that_follows_a_stream_still_holding_octets_is_cut_apart_from_it_and_after_it() {
    let mut link = StreamLink::up();
    link.hears(&peer_says(SupervisoryKind::Rnr, 0), 0);
    link.writes("abcdefghij", 10);
    link.hangs_up_and_is_followed(Carries::Stream, 20);
    link.writes("klmnopqrst", 30);
    link.hears(&peer_says(SupervisoryKind::Rr, 0), 1000);
    assert_eq!(link.sent(), text(&["abcdefgh", "ij", "klmnopqr", "st"]));
}

#[test]
fn a_session_of_packets_that_follows_a_stream_has_each_write_go_in_a_frame_of_its_own() {
    let mut link = StreamLink::up();
    link.hears(&peer_says(SupervisoryKind::Rnr, 0), 0);
    link.writes("ab", 10);
    link.hangs_up_and_is_followed(Carries::default(), 20);
    link.writes("cd", 30);
    link.writes("ef", 40);
    link.hears(&peer_says(SupervisoryKind::Rr, 0), 1000);
    link.steps(1000);
    assert_eq!(link.sent(), text(&["ab", "cd", "ef"]));
}

#[test]
fn a_stream_that_follows_a_session_of_packets_has_its_writes_go_in_one_frame() {
    let (mut lt, frame_tx, port_rx, packets) = connected_with_session();
    let now = Instant::now();
    hear_at(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0), now);
    packets.send(Pid::NoLayer3, Bytes::from_static(b"packet")).unwrap();
    packets.disconnect().unwrap();
    stepped(&mut lt, now);

    let (attachment, stream) = session::attach();
    lt.attach(attachment.carrying(Carries::Stream), None);
    stream.send(Pid::NoLayer3, Bytes::from_static(b"ab")).unwrap();
    stream.send(Pid::NoLayer3, Bytes::from_static(b"cd")).unwrap();
    stepped(&mut lt, now);
    hear_at(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 0), now);
    assert_eq!(i_frames_of(&port_rx), text(&["packet", "abcd"]));
}

#[test]
fn what_a_stream_left_waiting_stays_apart_from_the_next_stream_when_the_link_starts_over() {
    let mut link = StreamLink::up();
    link.hears(&peer_says(SupervisoryKind::Rnr, 0), 0);
    link.writes("ab", 10);
    link.hangs_up_and_is_followed(Carries::Stream, 20);
    link.writes("cd", 30);
    link.hears(&sabm_frame(), 1000);
    assert_eq!(link.sent(), text(&["ab", "cd"]));
    assert_eq!(counts(&link.stream), (1, 0, 1));
}

#[test]
fn an_abort_drops_what_a_stream_holds() {
    let mut link = StreamLink::up();
    link.writes("ab", 0);
    link.hears(&peer_says(SupervisoryKind::Rr, 1), 50);
    link.writes("cd", 100);
    assert_eq!(link.sent(), text(&["ab"]));
    link.wakes(Woke::Aborted(Writer::Text), 110);
    assert_eq!(rest(&mut link.stream), [Received::Closed(Closed::Local)]);
    assert!(matches!(controls(&link.port_rx)[..], [control] if is_disc(&control)));
}

#[test]
fn a_loss_makes_the_next_frames_of_a_stream_shorter_and_they_grow_back_when_nothing_is_lost() {
    let mut link = StreamLink::cut_between(64, 256);
    link.writes_sevens(4000);
    assert_eq!((link.lengths_sent(), link.size()), (vec![256; 4], Some(256)));
    link.hears(&peer_says(SupervisoryKind::Rej, 1), 10);
    assert_eq!(link.lengths_sent(), [256, 256, 256, 160]);
    let mut grown = Vec::new();
    for (ms, nr) in (20..).zip([2, 3, 4, 5, 6, 7, 0, 1]) {
        link.hears(&peer_says(SupervisoryKind::Rr, nr), ms);
        grown.extend(link.lengths_sent());
    }
    assert_eq!(grown, [192, 192, 192, 224, 224, 224, 224, 256]);
    assert_eq!(link.size(), Some(256));
    assert_eq!(link.stream.figures().paclen, Bounded::new(256));
}

#[test]
fn a_stream_on_a_port_with_one_paclen_is_cut_there_however_much_is_lost() {
    let mut link = StreamLink::cut_between(128, 128);
    link.writes_sevens(2000);
    assert_eq!(link.lengths_sent(), [128; 4]);
    for ms in 10..14 {
        link.hears(&peer_says(SupervisoryKind::Rej, 0), ms);
        assert_eq!(link.lengths_sent(), [128; 4]);
    }
    link.hears(&peer_says(SupervisoryKind::Rr, 4), 20);
    assert_eq!((link.lengths_sent(), link.size()), (vec![128; 4], Some(128)));
}

#[test]
fn a_link_adds_what_it_loses_to_its_ports_counts_and_a_new_link_starts_from_them() {
    let mut link = StreamLink::cut_between(64, 256);
    link.writes_sevens(1024);
    link.hears(&peer_says(SupervisoryKind::Rej, 1), 10);
    let mac = link.lt.switch.mac(port::num(1)).unwrap();
    assert_eq!(mac.starting_size(None, 0).get(), 160);

    let lost = Tally { frames: 4, data: 1000, lost: 1 };
    let mut next = StreamLink::on_a_port_that_lost(lost, ranged(64, 256));
    assert_eq!(next.size(), Some(128));
    next.writes_sevens(200);
    assert_eq!(next.lengths_sent(), [128, 72]);
}

const MOST_ARE_LOST: Tally = Tally { frames: 1, data: 480, lost: 5 };

#[test]
fn a_stream_is_cut_at_the_floor_when_most_is_lost_or_at_a_clients_paclen_that_is_less() {
    for (asked, size) in [(None, 64), (Some(100), 64), (Some(40), 40)] {
        let mut link = StreamLink::on_a_port_that_lost(MOST_ARE_LOST, ranged(64, 256));
        if let Some(asked) = asked {
            let paclen = Setting::Paclen(Bounded::new(asked).unwrap());
            assert_eq!(answered(&mut link.lt, Ask::Set(paclen.clone())), Some(paclen));
        }
        link.writes_sevens(2 * size);
        assert_eq!(link.lengths_sent(), [size; 2]);
        assert_eq!(link.size(), u32::try_from(size).ok());
    }
}

#[test]
fn a_packet_goes_whole_on_a_link_whose_streams_are_cut_short() {
    let mut link = StreamLink::on_a_port_that_lost(MOST_ARE_LOST, ranged(64, 256));
    let (attachment, circuit) = session::attach();
    link.joined_by(attachment);
    circuit.send(ip().into(), Bytes::from(vec![b'7'; 256])).unwrap();
    link.steps(0);
    assert_eq!(link.lengths_sent(), [256]);
}

#[test]
fn a_stream_that_is_compressed_goes_in_a_batch_of_frames_of_the_size_it_is_cut_at() {
    let mut link = Compressing::at(Modulus::Mod8);
    link.lt.paclen = ranged(64, 256).paclen;
    link.lt.counts.add(Tally { frames: 4, data: 1000, lost: 1 }, 20);
    let data = counted_lines(600);
    link.writes(&data, Instant::now());
    assert_eq!(link.sent(), compressed_batch_in(128, Pid::NoLayer3, &data));
}
