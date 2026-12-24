// SPDX-License-Identifier: ISC

use super::*;
use bytes::BytesMut;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use tokio::time::Instant;
use tokio_util::codec::Decoder;

use peer::{Address, HostName, LOOK_UP_EVERY, NameLookup};
use testing::ui;

struct Answers {
    now: Mutex<Result<Vec<IpAddr>, io::ErrorKind>>,
    asked: Mutex<Vec<Instant>>,
}

impl Answers {
    fn starting(with: Result<Vec<IpAddr>, io::ErrorKind>) -> Arc<Self> {
        Arc::new(Self { now: Mutex::new(with), asked: Mutex::default() })
    }

    fn become_these(&self, answer: Result<Vec<IpAddr>, io::ErrorKind>) {
        *self.now.lock().unwrap() = answer;
    }
}

#[tonic::async_trait]
impl NameLookup for Answers {
    async fn look_up(&self, _: &HostName) -> io::Result<Vec<IpAddr>> {
        self.asked.lock().unwrap().push(Instant::now());
        self.now.lock().unwrap().clone().map_err(io::Error::from)
    }
}

fn no_names() -> Arc<Answers> {
    Answers::starting(Err(io::ErrorKind::NotFound))
}

fn loopback(last: u8) -> IpAddr {
    Ipv4Addr::new(127, 0, 0, last).into()
}

fn named_peer(port: u16) -> Address {
    Address::Name { host: "n3hym.example.net".parse().unwrap(), port }
}

fn refusal(text: &str) -> String {
    parse_channel::<Address>(text).unwrap_err()
}

#[test]
fn a_peer_is_an_ip_address_or_a_host_name_and_a_port() {
    let peer = |text| parse_channel::<Address>(text).unwrap();
    assert_eq!(
        peer("ka5d=192.0.2.1:10093"),
        ("ka5d".to_owned(), Address::Ip((Ipv4Addr::new(192, 0, 2, 1), 10093).into()))
    );
    let v6 = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1);
    assert_eq!(
        peer("ky2d=[2001:db8::1]:10093"),
        ("ky2d".to_owned(), Address::Ip((v6, 10093).into()))
    );
    assert_eq!(peer("n3hym=n3hym.example.net:10093"), ("n3hym".to_owned(), named_peer(10093)));
}

#[test]
fn a_peer_with_no_port_or_no_host_or_a_host_that_is_neither_kind_is_refused() {
    assert_eq!(
        refusal("a=n3hym.example.net"),
        "'n3hym.example.net' is not host:port: it has no port"
    );
    assert_eq!(refusal("a=:10093"), "':10093' is not host:port: it has no host");
    assert_eq!(
        refusal("a=n3hym.example.net:axudp"),
        "'n3hym.example.net:axudp' is not host:port: the port is not a number from 0 to 65535"
    );
    assert_eq!(
        refusal("a=192.0.2.256:10093"),
        "'192.0.2.256:10093' is not host:port: the host is not an IP address or a DNS name"
    );
    assert_eq!(
        refusal("a=two words:10093"),
        "'two words:10093' is not host:port: the host is not an IP address or a DNS name"
    );
}

#[test]
fn the_trailer_is_crc_16_x25_low_byte_first() {
    // The check value of CRC-16/X.25: "123456789" -> 0x906E.
    assert_eq!(with_trailer(b"123456789"), b"123456789\x6e\x90".to_vec());
}

#[test]
fn a_datagram_whose_trailer_agrees_is_a_frame_and_one_that_does_not_is_not() {
    let datagram = with_trailer(b"a frame of some length");
    assert_eq!(frame_in(&datagram), Some(&b"a frame of some length"[..]));
    let mut corrupt = datagram.clone();
    corrupt[2] ^= 0x01;
    assert_eq!(frame_in(&corrupt), None);
    assert_eq!(frame_in(&with_trailer(b"1234567")), None, "nine bytes is a keepalive");
    assert_eq!(frame_in(&[]), None);
}

#[test]
fn a_frame_on_a_stream_is_fend_the_frame_and_its_trailer_fend() {
    assert_eq!(fended(&Framing::Trailer.body(b"123456789")), b"\xc0123456789\x6e\x90\xc0".to_vec());
}

#[test]
fn frames_read_off_a_stream_are_whole_however_it_arrives() {
    let good = b"\xc0123456789\x6e\x90\xc0";
    let corrupt = b"\xc0123456780\x6e\x90\xc0";
    let stream: Vec<u8> = [&good[..], &corrupt[..], &good[..]].concat();
    for piece in [1, 2, 5, stream.len()] {
        let mut codec = delimited(Framing::Trailer);
        let mut buf = BytesMut::new();
        let mut frames = Vec::new();
        for chunk in stream.chunks(piece) {
            buf.extend_from_slice(chunk);
            while let Some(frame) = codec.decode(&mut buf).unwrap() {
                frames.push(frame);
            }
        }
        assert_eq!(
            frames,
            vec![b"123456789".to_vec(), b"123456789".to_vec()],
            "in pieces of {piece}; the corrupt one is dropped"
        );
        assert!(buf.is_empty(), "nothing waits after the last FEND");
    }
}

#[test]
fn the_codec_reads_what_is_written() {
    let mut out = BytesMut::from(&fended(&Framing::Trailer.body(b"123456789"))[..]);
    assert_eq!(&out[..], b"\xc0123456789\x6e\x90\xc0");
    assert_eq!(delimited(Framing::Trailer).decode(&mut out).unwrap(), Some(b"123456789".to_vec()));
    assert_eq!(delimited(Framing::Trailer).decode(&mut out).unwrap(), None);
}

#[test]
fn a_kiss_data_frame_is_fend_the_port_zero_command_the_frame_fend() {
    assert_eq!(fended(&Framing::Kiss.body(b"a\xc0b")), b"\xc0\x00a\xdb\xdcb\xc0".to_vec());
}

#[test]
fn only_data_frames_for_port_zero_are_read_off_a_kiss_stream() {
    // TXDELAY, a frame, a frame for port 1, a data frame with nothing
    // in it, and another frame.
    let stream = b"\xc0\x01\x32\xc0\x00first\xc0\xc0\x10other port\xc0\x00\xc0\x00second\xc0";
    let mut src = BytesMut::from(&stream[..]);
    let frames: Vec<_> =
        std::iter::from_fn(|| delimited(Framing::Kiss).decode(&mut src).unwrap()).collect();
    assert_eq!(frames, vec![b"first".to_vec(), b"second".to_vec()]);
}

#[tokio::test]
async fn a_frame_crosses_two_axudp_peered_over_tcp_each_way() {
    let slave = over_tcp(Side::Listen("127.0.0.1:0".parse().unwrap()), no_names()).await;
    let stream_at = slave.listeners.at("channel.link").expect("it listens for its peer");
    let early = transmitted(&slave, b"too soon").await;
    assert_eq!((early.accepted, early.error.as_str()), (false, "the TCP peer is not connected"));

    let master = over_tcp(Side::Connect(Address::Ip(stream_at)), no_names()).await;
    both_connected(&slave, &master).await;

    let mut at_slave = hearing(&slave).await;
    let mut at_master = hearing(&master).await;
    let frame = b"a frame with \xc0 and \xdb in it";
    assert!(transmitted(&master, frame).await.accepted);
    assert!(transmitted(&slave, b"and back").await.accepted);
    let heard = next(&mut at_slave).await;
    assert_eq!((heard.channel.as_str(), heard.payload), ("link", Bytes::copy_from_slice(frame)));
    let heard = next(&mut at_master).await;
    assert_eq!(heard.payload, b"and back".to_vec());
}

#[tokio::test]
async fn a_tcp_peer_with_a_host_name_is_connected_to_at_the_address_the_name_has() {
    let slave = over_tcp(Side::Listen("127.0.0.1:0".parse().unwrap()), no_names()).await;
    let port = slave.listeners.at("channel.link").expect("it listens for its peer").port();
    let names = Answers::starting(Ok(vec![loopback(1)]));
    let master = over_tcp(Side::Connect(named_peer(port)), names).await;
    both_connected(&slave, &master).await;
}

async fn both_connected(slave: &Axinetd, master: &Axinetd) {
    let connected = |axinetd: &Axinetd| match &axinetd.channels["link"].peers[0] {
        Peer::Tcp { connected, .. } => connected.load(Ordering::SeqCst),
        Peer::Udp(_) => false,
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(connected(slave) && connected(master)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the two connect");
}

async fn over_tcp(side: Side, names: Arc<Answers>) -> Arc<Axinetd> {
    let unused: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let link = [("link".into(), Reach::Tcp(side, Framing::Trailer))];
    Axinetd::start(unused, &link, 500, names).await.unwrap()
}

fn on_link(payload: &[u8]) -> modem::TransmitRequest {
    modem::TransmitRequest {
        channel: "link".into(),
        modulation: 0,
        framing: 0,
        payload: Bytes::copy_from_slice(payload),
    }
}

async fn transmitted(axinetd: &Axinetd, payload: &[u8]) -> modem::TransmitResponse {
    axinetd.transmit(Request::new(on_link(payload))).await.unwrap().into_inner()
}

async fn hearing(axinetd: &Axinetd) -> <Axinetd as Modem>::ReceiveFramesStream {
    axinetd.receive_frames(Request::new(modem::ReceiveRequest {})).await.unwrap().into_inner()
}

async fn next(stream: &mut <Axinetd as Modem>::ReceiveFramesStream) -> modem::Frame {
    tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("a frame is heard")
        .expect("the stream goes on")
        .expect("a frame, not an error")
}

#[tokio::test]
async fn a_frame_transmitted_to_a_peer_is_received_there_as_it_was() {
    // Bind each first so the other can be told the port.
    let socket_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let socket_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let to_a = [("link".into(), Reach::Udp(Address::Ip(socket_a.local_addr().unwrap())))];
    let to_b = [("link".into(), Reach::Udp(Address::Ip(socket_b.local_addr().unwrap())))];
    let a = Axinetd::start_on(Some(socket_a), &to_b, 500, no_names()).await.unwrap();
    let b = Axinetd::start_on(Some(socket_b), &to_a, 500, no_names()).await.unwrap();

    let mut heard_at_b = hearing(&b).await;
    let sent = transmitted(&a, b"an AX.25 or ARNGLL frame").await;
    assert!(sent.accepted, "{}", sent.error);
    let frame = tokio::time::timeout(std::time::Duration::from_secs(5), heard_at_b.next())
        .await
        .expect("the frame should arrive")
        .unwrap()
        .unwrap();
    assert_eq!(frame.channel, "link");
    assert_eq!(frame.payload, b"an AX.25 or ARNGLL frame".to_vec());
    assert_eq!(frame.signal, None);

    let too_big = transmitted(&a, &[0; 499]).await;
    assert!(!too_big.accepted);
    assert_eq!(too_big.error, "501 bytes with the trailer, and the peer reads 500");
}

async fn over_udp(channels: &[(&str, Address)], names: &Arc<Answers>) -> Arc<Axinetd> {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let channels: Vec<_> = channels
        .iter()
        .map(|(name, peer)| ((*name).to_owned(), Reach::Udp(peer.clone())))
        .collect();
    Axinetd::start_on(Some(socket), &channels, 500, Arc::clone(names) as _).await.unwrap()
}

fn peer_address(axinetd: &Axinetd, channel: &str) -> watch::Receiver<Option<SocketAddr>> {
    match &axinetd.channels[channel].peers[0] {
        Peer::Udp(address) => address.clone(),
        Peer::Tcp { .. } => panic!("{channel} is a TCP channel"),
    }
}

async fn received(socket: &UdpSocket) -> Vec<u8> {
    let mut buf = [0; 500];
    let len = socket.recv(&mut buf).await.unwrap();
    buf[..len].to_vec()
}

#[tokio::test(start_paused = true)]
async fn a_channel_sends_to_the_address_its_peers_name_has_after_the_next_lookup() {
    let before = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = before.local_addr().unwrap().port();
    let after = UdpSocket::bind((loopback(2), port)).await.unwrap();
    let names = Answers::starting(Ok(vec![Ipv6Addr::LOCALHOST.into(), loopback(1)]));
    let axinetd = over_udp(&[("link", named_peer(port))], &names).await;
    let mut address = peer_address(&axinetd, "link");

    let first = SocketAddr::new(loopback(1), port);
    address.wait_for(|known| *known == Some(first)).await.unwrap();
    assert!(transmitted(&axinetd, b"to the first").await.accepted);
    assert_eq!(received(&before).await, with_trailer(b"to the first"));

    names.become_these(Ok(vec![loopback(2)]));
    let second = SocketAddr::new(loopback(2), port);
    address.wait_for(|known| *known == Some(second)).await.unwrap();
    assert!(transmitted(&axinetd, b"to the second").await.accepted);
    assert_eq!(received(&after).await, with_trailer(b"to the second"));
}

#[tokio::test(start_paused = true)]
async fn a_name_is_looked_up_at_the_start_and_every_five_minutes_and_a_failure_keeps_the_address() {
    let names = Answers::starting(Ok(vec![loopback(1)]));
    let axinetd = over_udp(&[("link", named_peer(10093))], &names).await;
    let started = Instant::now();
    let mut address = peer_address(&axinetd, "link");
    let first = Some(SocketAddr::new(loopback(1), 10093));
    address.wait_for(|known| *known == first).await.unwrap();

    names.become_these(Err(io::ErrorKind::TimedOut));
    tokio::time::sleep(2 * LOOK_UP_EVERY + Duration::from_secs(1)).await;
    let asked: Vec<u64> =
        names.asked.lock().unwrap().iter().map(|at| (*at - started).as_secs()).collect();
    assert_eq!(asked, [0, 300, 600]);
    assert_eq!(*address.borrow(), first);
}

#[tokio::test(start_paused = true)]
async fn a_name_that_does_not_resolve_leaves_its_channel_with_no_peer_and_the_others_working() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let at = peer.local_addr().unwrap();
    let names = no_names();
    let channels = [("link", Address::Ip(at)), ("lost", named_peer(at.port()))];
    let axinetd = over_udp(&channels, &names).await;
    let on_lost = || {
        axinetd.transmit(Request::new(modem::TransmitRequest {
            channel: "lost".into(),
            ..on_link(b"found")
        }))
    };

    let refused = on_lost().await.unwrap().into_inner();
    assert_eq!(
        (refused.accepted, refused.error.as_str()),
        (false, "the peer's address is not known")
    );
    assert!(transmitted(&axinetd, b"a frame").await.accepted);
    assert_eq!(received(&peer).await, with_trailer(b"a frame"));

    names.become_these(Ok(vec![loopback(1)]));
    peer_address(&axinetd, "lost").wait_for(Option::is_some).await.unwrap();
    assert!(on_lost().await.unwrap().into_inner().accepted);
    assert_eq!(received(&peer).await, with_trailer(b"found"));
}

fn sender_of(src: &str, peers: &[(&'static str, &str)]) -> Option<&'static str> {
    let peers = peers.iter().map(|&(channel, at)| (channel, at.parse().unwrap()));
    peer::sender_of(src.parse().unwrap(), peers)
}

#[test]
fn a_datagram_is_from_the_peer_whose_address_and_port_it_came_from() {
    let peers = [("ka5d", "192.0.2.1:10093"), ("hb1bbs", "192.0.2.3:10093")];
    assert_eq!(sender_of("192.0.2.3:10093", &peers), Some("hb1bbs"));
}

#[test]
fn a_datagram_from_another_port_is_from_the_one_peer_with_its_address() {
    let peers = [("ka5d", "192.0.2.1:10093"), ("hb1bbs", "192.0.2.3:10093")];
    assert_eq!(sender_of("192.0.2.3:40001", &peers), Some("hb1bbs"));
}

#[test]
fn a_datagram_from_neither_port_of_two_peers_at_one_address_is_from_nobody() {
    let peers = [("bbs", "192.0.2.1:10093"), ("chat", "192.0.2.1:10094")];
    assert_eq!(sender_of("192.0.2.1:40001", &peers), None);
}

#[test]
fn a_datagram_from_the_port_of_one_of_two_peers_at_one_address_is_from_that_one() {
    let peers = [("bbs", "192.0.2.1:10093"), ("chat", "192.0.2.1:10094")];
    assert_eq!(sender_of("192.0.2.1:10094", &peers), Some("chat"));
}

#[test]
fn a_datagram_from_an_address_no_peer_has_is_from_nobody() {
    let peers = [("ka5d", "192.0.2.1:10093"), ("hb1bbs", "192.0.2.3:10093")];
    assert_eq!(sender_of("192.0.2.4:10093", &peers), None);
}

#[tokio::test]
async fn a_peer_that_sends_from_another_port_is_heard_and_is_sent_to_at_its_own() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let behind_nat = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let link = [("link", Address::Ip(peer.local_addr().unwrap()))];
    let axinetd = over_udp(&link, &no_names()).await;
    let mut heard = hearing(&axinetd).await;

    let receiving_on = axinetd.receiving_on().unwrap().unwrap();
    behind_nat.send_to(&with_trailer(b"from another port"), receiving_on).await.unwrap();
    let frame = next(&mut heard).await;
    assert_eq!((frame.channel.as_str(), &frame.payload[..]), ("link", &b"from another port"[..]));

    assert!(transmitted(&axinetd, b"in answer").await.accepted);
    assert_eq!(received(&peer).await, with_trailer(b"in answer"));
}

#[test]
fn a_datagram_from_another_port_of_an_address_two_names_have_is_from_one_of_them() {
    let peers = [("kw1u", "192.0.2.1:10093"), ("kw1u-7", "192.0.2.1:10093")];
    assert_eq!(sender_of("192.0.2.1:40001", &peers), Some("kw1u"));
}

fn arguments(options: &[&str]) -> Vec<(String, Reach)> {
    let program = std::iter::once("axinetd");
    Args::try_parse_from(program.chain(options.iter().copied())).unwrap().channels()
}

#[tokio::test]
async fn an_option_that_names_a_channel_again_adds_a_route_to_it() {
    let one = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let other = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let to_one = format!("link={}", one.local_addr().unwrap());
    let to_other = format!("link={}", other.local_addr().unwrap());
    let channels = arguments(&["--peer", &to_one, "--peer", &to_other]);
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let axinetd = Axinetd::start_on(Some(socket), &channels, 500, no_names()).await.unwrap();

    let nodes = ui("NODES", "KZ2X", &[]);
    assert!(transmitted(&axinetd, &nodes).await.accepted);
    assert_eq!(received(&one).await, with_trailer(&nodes));
    assert_eq!(received(&other).await, with_trailer(&nodes));
}

#[tokio::test]
async fn a_station_is_sent_to_where_it_was_heard_and_what_it_sent_goes_to_no_other_peer() {
    let near = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let far = UdpSocket::bind((loopback(2), 0)).await.unwrap();
    let at = |socket: &UdpSocket| Address::Ip(socket.local_addr().unwrap());
    let axinetd = over_udp(&[("link", at(&near)), ("link", at(&far))], &no_names()).await;
    let mut heard = hearing(&axinetd).await;

    let call = ui("KZ2X", "N7LEM", &[]);
    let receiving_on = axinetd.receiving_on().unwrap().unwrap();
    near.send_to(&with_trailer(&call), receiving_on).await.unwrap();
    let frame = next(&mut heard).await;
    assert_eq!((frame.channel.as_str(), &frame.payload[..]), ("link", &call[..]));

    let answer = ui("N7LEM", "KZ2X", &[]);
    let nodes = ui("NODES", "KZ2X", &[]);
    assert!(transmitted(&axinetd, &answer).await.accepted);
    assert!(transmitted(&axinetd, &nodes).await.accepted);
    assert_eq!(received(&near).await, with_trailer(&answer));
    assert_eq!(received(&near).await, with_trailer(&nodes));
    assert_eq!(received(&far).await, with_trailer(&nodes), "the first frame it is sent");
}

#[tokio::test(start_paused = true)]
async fn two_names_for_one_address_are_sent_one_copy() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let at = peer.local_addr().unwrap();
    let names = Answers::starting(Ok(vec![loopback(1)]));
    let channels = [("link", named_peer(at.port())), ("link", Address::Ip(at))];
    let axinetd = over_udp(&channels, &names).await;
    peer_address(&axinetd, "link").wait_for(Option::is_some).await.unwrap();

    assert!(transmitted(&axinetd, b"first").await.accepted);
    assert!(transmitted(&axinetd, b"second").await.accepted);
    assert_eq!(received(&peer).await, with_trailer(b"first"));
    assert_eq!(received(&peer).await, with_trailer(b"second"));
}

#[tokio::test]
async fn a_frame_for_everyone_is_accepted_when_one_of_two_peers_takes_it() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let channels = [
        ("link".into(), Reach::Tcp(Side::Listen("127.0.0.1:0".parse().unwrap()), Framing::Trailer)),
        ("link".into(), Reach::Udp(Address::Ip(peer.local_addr().unwrap()))),
    ];
    let axinetd = Axinetd::start_on(Some(socket), &channels, 500, no_names()).await.unwrap();

    let nodes = ui("NODES", "KZ2X", &[]);
    assert!(transmitted(&axinetd, &nodes).await.accepted);
    assert_eq!(received(&peer).await, with_trailer(&nodes));
}

mod properties {
    use proptest::prelude::*;

    use super::*;

    /// A frame as short as AX.25 allows and longer: two addresses
    /// and a control byte make fifteen.
    fn frame() -> impl Strategy<Value = Vec<u8>> {
        prop::collection::vec(any::<u8>(), 15..=330)
    }

    fn framing() -> impl Strategy<Value = Framing> {
        prop_oneof![Just(Framing::Trailer), Just(Framing::Kiss)]
    }

    fn decode_all(framing: Framing, stream: &[u8]) -> Vec<Vec<u8>> {
        let mut src = BytesMut::from(stream);
        std::iter::from_fn(|| delimited(framing).decode(&mut src).expect("decoding reads memory"))
            .collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_datagram_s_trailer_gives_back_its_frame(frame in frame()) {
            let datagram = with_trailer(&frame);
            prop_assert_eq!(frame_in(&datagram), Some(frame.as_slice()));
        }

        #[test]
        fn frames_on_the_stream_decode_in_order(
            framing in framing(),
            frames in prop::collection::vec(frame(), 1..6),
        ) {
            let mut stream = BytesMut::new();
            for frame in &frames {
                stream.extend_from_slice(&fended(&framing.body(frame)));
            }
            prop_assert_eq!(decode_all(framing, &stream), frames);
        }

        #[test]
        fn any_stream_decodes_or_is_skipped(
            framing in framing(),
            bytes in prop::collection::vec(any::<u8>(), 0..1024),
        ) {
            decode_all(framing, &bytes);
        }
    }
}
