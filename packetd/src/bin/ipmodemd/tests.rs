// SPDX-License-Identifier: ISC

use super::*;
use bytes::BytesMut;
use clap::error::ErrorKind;
use rustix::net::sockopt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpSocket, UdpSocket};
use tokio::sync::oneshot;
use tokio::time::Instant;
use tokio_util::codec::Decoder;
use urf::arngll::HamAddr;
use urf::arngll::testing::ham;
use urf::listen;

use config::{Bind, Socket};
use peer::{Address, HostName, LOOK_UP_EVERY, NameLookup};
use sockets::Sockets;
use testing::{DISC, I, SABM, SABME, ack, arngll, asking, frame, ui};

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

struct Asked {
    host: HostName,
    answer: oneshot::Sender<io::Result<Vec<IpAddr>>>,
}

struct Asking(mpsc::UnboundedSender<Asked>);

#[tonic::async_trait]
impl NameLookup for Asking {
    async fn look_up(&self, host: &HostName) -> io::Result<Vec<IpAddr>> {
        let (answer, answered) = oneshot::channel();
        let _ = self.0.send(Asked { host: host.clone(), answer });
        answered.await.unwrap_or_else(|_| Err(io::ErrorKind::NotFound.into()))
    }
}

fn no_names() -> Arc<Answers> {
    Answers::starting(Err(io::ErrorKind::NotFound))
}

fn loopback(last: u8) -> IpAddr {
    Ipv4Addr::new(127, 0, 0, last).into()
}

fn parsed(arguments: &[&str]) -> Result<Args, clap::Error> {
    Args::try_parse_from(std::iter::once("ipmodemd").chain(arguments.iter().copied()))
}

fn file(channels: &str) -> Config {
    Config::parse(&format!("listen unix \"/run/ipmodemd.sock\"\n{channels}")).unwrap()
}

fn over_udp(host: &str, port: u16) -> Config {
    file(&format!(
        r#"
socket "udp" bind udp "127.0.0.1" 0
channel "link" {{ route "n7lem" udp "udp" "{host}" {port}; }}
"#
    ))
}

fn connecting_over_tcp(host: &str, port: u16) -> Config {
    file(&format!(r#"channel "link" {{ route "n7lem" tcp connect "{host}" {port}; }}"#))
}

fn listening_over_tcp() -> Config {
    file(
        r#"
socket "tcp0" bind tcp "127.0.0.1" 0
channel "link" { route "n7lem" tcp listen "tcp0" "127.0.0.1"; }
"#,
    )
}

fn saying(dst: &str, info: &[u8]) -> Vec<u8> {
    frame(dst, "KZ2X", &[], &[b"\x03\xf0", info].concat())
}

fn to_n7lem(info: &[u8]) -> Vec<u8> {
    saying("N7LEM", info)
}

fn to_n7lem_of(octets: usize) -> Vec<u8> {
    to_n7lem(&vec![0; octets - to_n7lem(b"").len()])
}

async fn started(config: &Config, names: Arc<Answers>) -> Arc<Ipmodemd> {
    let (ipmodemd, mut receiving) = Ipmodemd::start(config, names).await.unwrap();
    receiving.detach_all();
    ipmodemd
}

async fn started_on(sockets: Sockets, config: &Config, names: Arc<Answers>) -> Arc<Ipmodemd> {
    let (ipmodemd, mut receiving) = Ipmodemd::start_on(sockets, config, names).await;
    receiving.detach_all();
    ipmodemd
}

fn receiving_on(ipmodemd: &Ipmodemd) -> SocketAddr {
    ipmodemd.udp[0].sockets()[0].local_addr().unwrap()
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
    assert_eq!(frame_in(&[]), None);
}

#[test]
fn linbpqs_keepalive_has_no_trailer_that_agrees_and_is_no_frame() {
    assert_eq!(frame_in(b"Keepalive"), None);
}

#[test]
fn nine_bytes_whose_trailer_agrees_are_a_frame_as_any_others_are() {
    assert_eq!(frame_in(&with_trailer(b"1234567")), Some(&b"1234567"[..]));
}

#[test]
fn a_nine_byte_datagram_that_holds_an_arngll_acknowledgment_is_a_frame() {
    let ack = b"\x21\x5c\xdc\x21\x48\x12\x34";
    let datagram = with_trailer(ack);
    assert_eq!(datagram.len(), 9);
    assert_eq!(frame_in(&datagram), Some(&ack[..]));
}

#[test]
fn a_frame_on_a_stream_is_fend_the_frame_and_its_trailer_fend() {
    assert_eq!(fended(&Framing::Trailer.body(b"123456789")), b"\xc0123456789\x6e\x90\xc0".to_vec());
}

fn read_in_pieces(framing: Framing, stream: &[u8], piece: usize) -> Vec<Vec<u8>> {
    let mut codec = delimited(framing);
    let mut buf = BytesMut::new();
    let mut frames = Vec::new();
    for chunk in stream.chunks(piece) {
        buf.extend_from_slice(chunk);
        while let Some(frame) = codec.decode(&mut buf).unwrap() {
            frames.push(frame);
        }
    }
    assert!(buf.is_empty(), "nothing waits after the last frame");
    frames
}

#[test]
fn frames_read_off_a_stream_are_whole_however_it_arrives() {
    let good = b"\xc0123456789\x6e\x90\xc0";
    let corrupt = b"\xc0123456780\x6e\x90\xc0";
    let stream: Vec<u8> = [&good[..], &corrupt[..], &good[..]].concat();
    for piece in [1, 2, 5, stream.len()] {
        assert_eq!(
            read_in_pieces(Framing::Trailer, &stream, piece),
            vec![b"123456789".to_vec(), b"123456789".to_vec()],
            "in pieces of {piece}; the corrupt one is dropped"
        );
    }
}

#[test]
fn a_frame_on_an_xaxtcp_stream_is_its_length_with_the_trailer_the_frame_and_the_trailer() {
    let body = Framing::Xaxtcp.body(b"123456789");
    assert_eq!(Framing::Xaxtcp.on_stream(&body).unwrap(), b"\x00\x0b123456789\x6e\x90".to_vec());
}

#[test]
fn fend_and_fesc_are_not_escaped_on_an_xaxtcp_stream() {
    assert_eq!(Framing::Xaxtcp.on_stream(b"a\xc0\xdb").unwrap(), b"\x00\x03a\xc0\xdb".to_vec());
}

#[test]
fn an_xaxtcp_stream_carries_no_more_than_its_length_field_can_say() {
    let longest = Framing::Xaxtcp.on_stream(&[0x41; 65_535]).unwrap();
    assert_eq!((longest.len(), &longest[..3]), (65_537, &b"\xff\xffA"[..]));
    assert!(Framing::Xaxtcp.on_stream(&[0x41; 65_536]).is_err());
}

#[test]
fn frames_read_off_an_xaxtcp_stream_are_whole_however_it_arrives() {
    let good = b"\x00\x0b123456789\x6e\x90";
    let corrupt = b"\x00\x0b123456780\x6e\x90";
    let empty = b"\x00\x00";
    let stream: Vec<u8> = [&good[..], &corrupt[..], &empty[..], &good[..]].concat();
    for piece in [1, 3, 5, stream.len()] {
        assert_eq!(
            read_in_pieces(Framing::Xaxtcp, &stream, piece),
            vec![b"123456789".to_vec(), b"123456789".to_vec()],
            "in pieces of {piece}; the corrupt one and the empty one are dropped"
        );
    }
}

const KIDDER_FROM_KZ2X_10: &[u8] =
    b"\x96\x92\x88\x88\x8a\xa4\xe0\x96\xb4\x64\xb0\x40\x40\x75\x03\xf0";

#[test]
fn the_first_frame_to_an_xaxtcp_server_is_an_empty_ui_frame_from_this_station_to_its_alias() {
    let frame = first_frame("kidder".parse().unwrap(), "kz2x-10".parse().unwrap());
    assert_eq!(frame, KIDDER_FROM_KZ2X_10);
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

#[test]
fn a_frame_longer_than_a_datagram_carries_ends_the_stream() {
    let longest = Framing::Trailer.body(&[0xC0; 65_533]);
    let mut src = BytesMut::from(&fended(&longest)[..]);
    let frame = delimited(Framing::Trailer).decode(&mut src).unwrap();
    assert_eq!(frame, Some(vec![0xC0; 65_533]));

    let mut src = BytesMut::from(&[b'x'; 131_071][..]);
    let refused = delimited(Framing::Trailer).decode(&mut src).unwrap_err();
    assert_eq!(refused.to_string(), "a frame is longer than 131070 octets");
}

#[tokio::test]
async fn a_frame_crosses_two_axudp_peered_over_tcp_each_way() {
    let slave = started(&listening_over_tcp(), no_names()).await;
    let stream_at = slave.listeners.at("socket.tcp0").expect("it listens for its peer");
    let early = transmitted(&slave, &to_n7lem(b"too soon")).await;
    assert_eq!((early.accepted, early.error.as_str()), (false, "the TCP peer is not connected"));

    let master = started(&connecting_over_tcp("127.0.0.1", stream_at.port()), no_names()).await;
    both_connected(&slave, &master).await;

    let mut at_slave = hearing(&slave).await;
    let mut at_master = hearing(&master).await;
    let frame = to_n7lem(b"a frame with \xc0 and \xdb in it");
    let back = to_n7lem(b"and back");
    assert!(transmitted(&master, &frame).await.accepted);
    assert!(transmitted(&slave, &back).await.accepted);
    let heard = next(&mut at_slave).await;
    assert_eq!((heard.channel.as_str(), heard.payload), ("link", Bytes::from(frame)));
    let heard = next(&mut at_master).await;
    assert_eq!(heard.payload, back);
}

async fn closing_the_next_connection(server: &TcpListener) -> Instant {
    drop(server.accept().await.unwrap());
    Instant::now()
}

#[tokio::test(start_paused = true)]
async fn a_tcp_peer_that_closes_each_connection_at_once_is_called_again_after_a_wait_that_grows() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    let _ipmodemd = started(&connecting_over_tcp("127.0.0.1", port), no_names()).await;

    let first = closing_the_next_connection(&server).await;
    let second = closing_the_next_connection(&server).await;
    let third = closing_the_next_connection(&server).await;

    let ms = Duration::from_millis;
    let waits = [second - first, third - second];
    assert!(ms(100) <= waits[0] && waits[0] < ms(200), "{waits:?}");
    assert!(ms(200) <= waits[1] && waits[1] < ms(400), "{waits:?}");
}

#[tokio::test(start_paused = true)]
async fn a_tcp_peer_lost_after_it_stayed_connected_is_called_again_at_once() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    let _ipmodemd = started(&connecting_over_tcp("127.0.0.1", port), no_names()).await;

    let (kept, _) = server.accept().await.unwrap();
    tokio::time::sleep(RECONNECT).await;
    drop(kept);
    let lost = Instant::now();

    let again = closing_the_next_connection(&server).await;
    assert_eq!(again - lost, Duration::ZERO);
    let after_that = closing_the_next_connection(&server).await;
    let wait = after_that - again;
    assert!(Duration::from_millis(100) <= wait && wait < Duration::from_millis(200), "{wait:?}");
}

async fn next_connection(server: &TcpListener) -> TcpStream {
    let accepted = tokio::time::timeout(Duration::from_secs(5), server.accept()).await;
    accepted.expect("ipmodemd connects").unwrap().0
}

#[tokio::test]
async fn an_xaxtcp_server_is_sent_the_first_frame_on_each_connection_and_then_the_channels_frames()
{
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    let config = file(&format!(
        r#"
channel "link" {{
    route "g8pzt" xaxtcp connect "127.0.0.1" {port} alias="KIDDER" from="KZ2X-10"
}}
"#
    ));
    let ipmodemd = started(&config, no_names()).await;
    let mut heard = hearing(&ipmodemd).await;
    let first = [&b"\x00\x12"[..], &with_trailer(KIDDER_FROM_KZ2X_10)].concat();

    let mut connection = next_connection(&server).await;
    read_exactly(&mut connection, &first).await;

    connection.write_all(b"\x00\x0b123456789\x6e\x90").await.unwrap();
    let frame = next(&mut heard).await;
    assert_eq!((frame.channel.as_str(), &frame.payload[..]), ("link", &b"123456789"[..]));

    let to_g8pzt = saying("G8PZT", b"a \xc0 and \xdb in it");
    assert!(transmitted(&ipmodemd, &to_g8pzt).await.accepted);
    let record = [&b"\x00\x21"[..], &with_trailer(&to_g8pzt)].concat();
    read_exactly(&mut connection, &record).await;

    drop(connection);
    let mut connection = next_connection(&server).await;
    read_exactly(&mut connection, &first).await;
}

#[tokio::test]
async fn a_tcp_peer_with_a_host_name_is_connected_to_at_the_address_the_name_has() {
    let slave = started(&listening_over_tcp(), no_names()).await;
    let port = slave.listeners.at("socket.tcp0").expect("it listens for its peer").port();
    let names = Answers::starting(Ok(vec![loopback(1)]));
    let master = started(&connecting_over_tcp("n3hym.example.net", port), names).await;
    both_connected(&slave, &master).await;
}

fn connected(ipmodemd: &Ipmodemd) -> bool {
    match &ipmodemd.channels["link"].peers[0] {
        Peer::Tcp { outbox, .. } => !outbox.borrow().is_closed(),
        Peer::Udp { .. } => false,
    }
}

async fn both_connected(slave: &Ipmodemd, master: &Ipmodemd) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(connected(slave) && connected(master)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the two connect");
}

fn on_link(payload: &[u8]) -> modem::TransmitRequest {
    modem::TransmitRequest {
        channel: "link".into(),
        modulation: 0,
        framing: 0,
        payload: Bytes::copy_from_slice(payload),
        skip_persistence: false,
        longest_wait_ns: None,
    }
}

async fn transmitted(ipmodemd: &Ipmodemd, payload: &[u8]) -> modem::TransmitResponse {
    answered(ipmodemd, on_link(payload)).await
}

async fn answered(ipmodemd: &Ipmodemd, request: modem::TransmitRequest) -> modem::TransmitResponse {
    answer(ipmodemd.transmit_frame(request).await).await
}

async fn hearing(ipmodemd: &Arc<Ipmodemd>) -> <Service as Modem>::ReceiveFramesStream {
    let service = Service(Arc::clone(ipmodemd));
    service.receive_frames(Request::new(modem::ReceiveRequest {})).await.unwrap().into_inner()
}

async fn next(stream: &mut <Service as Modem>::ReceiveFramesStream) -> modem::Frame {
    tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("a frame is heard")
        .expect("the stream goes on")
        .expect("a frame, not an error")
}

#[tokio::test]
async fn a_frame_transmitted_to_a_peer_is_received_there_as_it_was() {
    // Bind each first so the other can be told the port.
    let socket = over_udp("127.0.0.1", 10093).udp;
    let sockets_a = Sockets::bind(&socket, &[]).unwrap();
    let sockets_b = Sockets::bind(&socket, &[]).unwrap();
    let peered = |sockets: &Sockets| {
        over_udp("127.0.0.1", sockets.listeners.at("socket.udp").unwrap().port())
    };
    let (to_a, to_b) = (peered(&sockets_a), peered(&sockets_b));
    let a = started_on(sockets_a, &to_b, no_names()).await;
    let b = started_on(sockets_b, &to_a, no_names()).await;

    let mut heard_at_b = hearing(&b).await;
    let sent_frame = to_n7lem(b"an AX.25 frame");
    let sent = transmitted(&a, &sent_frame).await;
    assert!(sent.accepted, "{}", sent.error);
    let frame = tokio::time::timeout(std::time::Duration::from_secs(5), heard_at_b.next())
        .await
        .expect("the frame should arrive")
        .unwrap()
        .unwrap();
    assert_eq!(frame.channel, "link");
    assert_eq!(frame.payload, sent_frame);
    assert_eq!(frame.signal, None);

    let too_big = transmitted(&a, &to_n7lem_of(499)).await;
    assert!(!too_big.accepted);
    assert_eq!(too_big.error, "501 bytes with the trailer, and the peer reads 500");
}

fn arngll_over_udp(port: u16) -> Config {
    file(&format!(
        r#"
socket "udp" bind udp "127.0.0.1" 0
channel "link" {{
    broadcast "NODES" arngll=#true
    route "peer" udp "udp" "127.0.0.1" {port}
}}
"#
    ))
}

#[tokio::test]
async fn arngll_frames_and_acknowledgments_cross_between_the_channels_of_two_modems() {
    let socket = arngll_over_udp(10093).udp;
    let sockets_a = Sockets::bind(&socket, &[]).unwrap();
    let sockets_b = Sockets::bind(&socket, &[]).unwrap();
    let peered =
        |sockets: &Sockets| arngll_over_udp(sockets.listeners.at("socket.udp").unwrap().port());
    let (to_a, to_b) = (peered(&sockets_a), peered(&sockets_b));
    let a = started_on(sockets_a, &to_b, no_names()).await;
    let b = started_on(sockets_b, &to_a, no_names()).await;
    let mut heard_at_a = hearing(&a).await;
    let mut heard_at_b = hearing(&b).await;

    let data = asking(ham("N7LEM"), "KZ2X", None);
    let answer = transmitted(&a, &data).await;
    let error = "no route names ARNGLL station N7LEM and it has not been heard".to_owned();
    assert_eq!(answer, modem::TransmitResponse { no_route: true, ..refused(error) });

    let to_everyone = arngll(HamAddr::BROADCAST, "N7LEM", None);
    assert_eq!(transmitted(&b, &to_everyone).await, accepted());
    assert_eq!(next(&mut heard_at_a).await.payload, to_everyone);

    assert_eq!(transmitted(&a, &data).await, accepted());
    assert_eq!(next(&mut heard_at_b).await.payload, data);

    let acknowledgment = ack("N7LEM", 0x7a85);
    assert_eq!(transmitted(&b, &acknowledgment).await, accepted());
    assert_eq!(next(&mut heard_at_a).await.payload, acknowledgment);
}

#[tokio::test]
async fn an_arngll_group_frame_is_refused_unless_the_channel_allows_it() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let ipmodemd = started(&over_udp("127.0.0.1", port_of(&peer)), no_names()).await;
    let to_everyone = transmitted(&ipmodemd, &arngll(HamAddr::BROADCAST, "KZ2X", None)).await;
    let why = "the frame is for the ARNGLL group FFFF, and the channel's broadcast line does \
               not say arngll=#true";
    assert_eq!(to_everyone, refused(why.to_owned()));
}

#[tokio::test]
async fn an_arngll_acknowledgment_needs_no_word_and_goes_only_where_the_frame_came_from() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let ipmodemd = started(&over_udp("127.0.0.1", port_of(&peer)), no_names()).await;
    let mut heard = hearing(&ipmodemd).await;
    let acknowledgment = ack("KZ2X", 0x8515);
    let error = "no frame has been heard that asks for the ARNGLL acknowledgment 8515".to_owned();
    let unasked = modem::TransmitResponse { no_route: true, ..refused(error) };
    assert_eq!(transmitted(&ipmodemd, &acknowledgment).await, unasked);

    let asks = asking(ham("KZ2X"), "N7LEM", None);
    peer.send_to(&with_trailer(&asks), receiving_on(&ipmodemd)).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, asks);
    assert_eq!(transmitted(&ipmodemd, &acknowledgment).await, accepted());
    assert_eq!(received(&peer).await, with_trailer(&acknowledgment));
    assert_eq!(transmitted(&ipmodemd, &acknowledgment).await, unasked);
}

#[tokio::test]
async fn an_arngll_frame_from_one_peer_is_not_sent_on_to_another() {
    let near = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let far = UdpSocket::bind((loopback(2), 0)).await.unwrap();
    let config = file(&format!(
        r#"
socket "udp" bind udp "127.0.0.1" 0
channel "link" {{
    broadcast "NODES" arngll=#true
    route "near" udp "udp" "127.0.0.1" {}
    route "far"  udp "udp" "127.0.0.2" {}
}}
"#,
        port_of(&near),
        port_of(&far),
    ));
    let ipmodemd = started(&config, no_names()).await;
    let mut heard = hearing(&ipmodemd).await;
    let from_near = arngll(HamAddr::BROADCAST, "N7LEM", None);
    near.send_to(&with_trailer(&from_near), receiving_on(&ipmodemd)).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, from_near);

    let ours = arngll(HamAddr::BROADCAST, "KZ2X", None);
    assert_eq!(transmitted(&ipmodemd, &ours).await, accepted());
    assert_eq!(received(&far).await, with_trailer(&ours), "the first frame it is sent");
}

#[tokio::test]
async fn the_frames_of_a_stream_are_answered_in_order_and_a_refused_one_does_not_end_it() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let ipmodemd = started(&over_udp("127.0.0.1", port_of(&peer)), no_names()).await;
    let bound = listen::bind(&"127.0.0.1:0".parse().unwrap()).await.unwrap();
    let address = format!("http://{}", bound.at().unwrap()).parse().unwrap();
    let router =
        tonic::transport::Server::builder().add_service(ModemServer::new(Service(ipmodemd)));
    tokio::spawn(listen::serve(bound.incoming(), router));

    let mut client = modem::modem_client::ModemClient::new(urf::dial::dial_lazy(&address));
    let [first, last] = [&b"first"[..], b"last"].map(to_n7lem);
    let elsewhere = modem::TransmitRequest { channel: "elsewhere".into(), ..on_link(&first) };
    let frames = tokio_stream::iter([
        on_link(&first),
        on_link(&to_n7lem_of(499)),
        elsewhere,
        on_link(&last),
    ]);
    let results = client.transmit(frames).await.unwrap().into_inner();
    let results: Vec<_> = results.map(Result::unwrap).collect().await;
    let too_big = "501 bytes with the trailer, and the peer reads 500";
    assert_eq!(
        results,
        [
            accepted(),
            refused(too_big.to_owned()),
            refused("unknown channel: 'elsewhere'".to_owned()),
            accepted(),
        ]
    );
    assert_eq!(received(&peer).await, with_trailer(&first));
    assert_eq!(received(&peer).await, with_trailer(&last));
}

#[tokio::test]
async fn a_frame_that_may_not_wait_at_all_is_sent_to_no_peer_and_is_answered_too_late() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let ipmodemd = started(&over_udp("127.0.0.1", port_of(&peer)), no_names()).await;
    let waiting = |longest_wait_ns, info| modem::TransmitRequest {
        longest_wait_ns,
        ..on_link(&to_n7lem(info))
    };
    assert_eq!(answered(&ipmodemd, waiting(Some(0), b"late")).await, too_late());
    assert_eq!(answered(&ipmodemd, waiting(Some(60_000_000_000), b"timely")).await, accepted());
    assert_eq!(received(&peer).await, with_trailer(&to_n7lem(b"timely")));
}

#[tokio::test(start_paused = true)]
async fn a_frame_queued_for_a_tcp_peer_past_its_deadline_is_not_written_and_is_answered_too_late() {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut stream = Vec::new();

    let (timely, taken) = Outgoing::new(b"timely".to_vec(), Some(deadline));
    tokio::time::advance(Duration::from_secs(59)).await;
    timely.write_to(&mut stream).await.unwrap();
    assert_eq!(answer(Ok(taken)).await, accepted());

    let (late, taken) = Outgoing::new(b"late".to_vec(), Some(deadline));
    tokio::time::advance(Duration::from_secs(1)).await;
    late.write_to(&mut stream).await.unwrap();
    assert_eq!(answer(Ok(taken)).await, too_late());

    let (unhurried, taken) = Outgoing::new(b" and unhurried".to_vec(), None);
    assert_eq!(answer(Ok(taken)).await, accepted());
    unhurried.write_to(&mut stream).await.unwrap();
    assert_eq!(stream, b"timely and unhurried");
}

#[tokio::test]
async fn a_frame_with_a_deadline_is_refused_if_the_connection_ends_before_it_is_written() {
    let deadline = Instant::now() + Duration::from_secs(60);
    let (queued, taken) = Outgoing::new(b"never written".to_vec(), Some(deadline));
    drop(queued);
    let why = "the TCP connection ended before the frame was written";
    assert_eq!(answer(Ok(taken)).await, refused(why.to_owned()));
}

#[tokio::test]
async fn a_frame_with_a_deadline_crosses_to_a_tcp_peer_that_is_connected() {
    let slave = started(&listening_over_tcp(), no_names()).await;
    let stream_at = slave.listeners.at("socket.tcp0").expect("it listens for its peer");
    let master = started(&connecting_over_tcp("127.0.0.1", stream_at.port()), no_names()).await;
    both_connected(&slave, &master).await;
    let mut at_slave = hearing(&slave).await;
    let frame = to_n7lem(b"timely");
    let request =
        modem::TransmitRequest { longest_wait_ns: Some(60_000_000_000), ..on_link(&frame) };
    assert_eq!(answered(&master, request).await, accepted());
    assert_eq!(next(&mut at_slave).await.payload, frame);
}

fn port_of(socket: &UdpSocket) -> u16 {
    socket.local_addr().unwrap().port()
}

fn peer_address(ipmodemd: &Ipmodemd, channel: &str) -> watch::Receiver<Option<SocketAddr>> {
    match &ipmodemd.channels[channel].peers[0] {
        Peer::Udp { address, .. } => address.clone(),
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
    let port = port_of(&before);
    let after = UdpSocket::bind((loopback(2), port)).await.unwrap();
    let names = Answers::starting(Ok(vec![Ipv6Addr::LOCALHOST.into(), loopback(1)]));
    let ipmodemd = started(&over_udp("n3hym.example.net", port), Arc::clone(&names)).await;
    let mut address = peer_address(&ipmodemd, "link");

    let first = SocketAddr::new(loopback(1), port);
    address.wait_for(|known| *known == Some(first)).await.unwrap();
    assert!(transmitted(&ipmodemd, &to_n7lem(b"to the first")).await.accepted);
    assert_eq!(received(&before).await, with_trailer(&to_n7lem(b"to the first")));

    names.become_these(Ok(vec![loopback(2)]));
    let second = SocketAddr::new(loopback(2), port);
    address.wait_for(|known| *known == Some(second)).await.unwrap();
    assert!(transmitted(&ipmodemd, &to_n7lem(b"to the second")).await.accepted);
    assert_eq!(received(&after).await, with_trailer(&to_n7lem(b"to the second")));
}

#[tokio::test(start_paused = true)]
async fn a_name_is_looked_up_at_the_start_and_every_five_minutes_and_a_failure_keeps_the_address() {
    let names = Answers::starting(Ok(vec![loopback(1)]));
    let ipmodemd = started(&over_udp("n3hym.example.net", 10093), Arc::clone(&names)).await;
    let started = Instant::now();
    let mut address = peer_address(&ipmodemd, "link");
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
    let names = no_names();
    let config = file(&format!(
        r#"
socket "udp" bind udp "127.0.0.1" 0
channel "link" {{ route "n7lem" udp "udp" "127.0.0.1" {port}; }}
channel "lost" {{ route "n7lem" udp "udp" "n3hym.example.net" {port}; }}
"#,
        port = port_of(&peer),
    ));
    let ipmodemd = started(&config, Arc::clone(&names)).await;
    let found = to_n7lem(b"found");
    let on_lost = || {
        answered(&ipmodemd, modem::TransmitRequest { channel: "lost".into(), ..on_link(&found) })
    };

    let refused = on_lost().await;
    let error = "the peer's address is not known".to_owned();
    assert_eq!(refused, modem::TransmitResponse { error, ..Default::default() });
    assert!(transmitted(&ipmodemd, &to_n7lem(b"a frame")).await.accepted);
    assert_eq!(received(&peer).await, with_trailer(&to_n7lem(b"a frame")));

    names.become_these(Ok(vec![loopback(1)]));
    peer_address(&ipmodemd, "lost").wait_for(Option::is_some).await.unwrap();
    assert!(on_lost().await.accepted);
    assert_eq!(received(&peer).await, with_trailer(&found));
}

#[tokio::test(start_paused = true)]
async fn ipmodemd_starts_once_every_peers_name_has_been_looked_up_though_one_is_not_found() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = peer.local_addr().unwrap().port();
    let config = file(&format!(
        r#"
socket "udp" bind udp "127.0.0.1" 0
channel "link" {{
    broadcast "NODES"
    route "n3hym" udp "udp" "n3hym.example.net" {port}
    route "kw1u"  udp "udp" "kw1u.example.net" {port}
}}
"#
    ));
    let (ask, mut asked) = mpsc::unbounded_channel();
    let mut starting =
        tokio::spawn(async move { Ipmodemd::start(&config, Arc::new(Asking(ask))).await });
    let n3hym = asked.recv().await.unwrap();
    let kw1u = asked.recv().await.unwrap();
    assert_eq!(
        [&n3hym.host, &kw1u.host].map(ToString::to_string),
        ["n3hym.example.net", "kw1u.example.net"]
    );
    let minute = Duration::from_secs(60);
    assert!(tokio::time::timeout(minute, &mut starting).await.is_err(), "neither has ended");

    kw1u.answer.send(Err(io::ErrorKind::NotFound.into())).unwrap();
    assert!(tokio::time::timeout(minute, &mut starting).await.is_err(), "one has not ended");

    n3hym.answer.send(Ok(vec![loopback(1)])).unwrap();
    let (ipmodemd, _receiving) = starting.await.unwrap().unwrap();
    let nodes = ui("NODES", "KZ2X", &[]);
    assert!(transmitted(&ipmodemd, &nodes).await.accepted);
    assert_eq!(received(&peer).await, with_trailer(&nodes));
}

fn peers_at(src: &str, peers: &[(&'static str, &str)]) -> Vec<&'static str> {
    let peers = peers.iter().map(|&(channel, at)| (channel, at.parse().unwrap()));
    peer::peers_at(src.parse().unwrap(), peers)
}

#[test]
fn a_datagram_is_from_the_peer_whose_address_and_port_it_came_from() {
    let peers = [("ka5d", "192.0.2.1:10093"), ("hb1bbs", "192.0.2.3:10093")];
    assert_eq!(peers_at("192.0.2.3:10093", &peers), ["hb1bbs"]);
}

#[test]
fn a_datagram_from_another_port_is_from_the_one_peer_with_its_address() {
    let peers = [("ka5d", "192.0.2.1:10093"), ("hb1bbs", "192.0.2.3:10093")];
    assert_eq!(peers_at("192.0.2.3:40001", &peers), ["hb1bbs"]);
}

#[test]
fn a_datagram_from_neither_port_of_two_peers_at_one_address_is_from_nobody() {
    let peers = [("bbs", "192.0.2.1:10093"), ("chat", "192.0.2.1:10094")];
    assert_eq!(peers_at("192.0.2.1:40001", &peers), [""; 0]);
}

#[test]
fn a_datagram_from_the_port_of_one_of_two_peers_at_one_address_is_from_that_one() {
    let peers = [("bbs", "192.0.2.1:10093"), ("chat", "192.0.2.1:10094")];
    assert_eq!(peers_at("192.0.2.1:10094", &peers), ["chat"]);
}

#[test]
fn a_datagram_from_an_address_no_peer_has_is_from_nobody() {
    let peers = [("ka5d", "192.0.2.1:10093"), ("hb1bbs", "192.0.2.3:10093")];
    assert_eq!(peers_at("192.0.2.4:10093", &peers), [""; 0]);
}

#[test]
fn a_datagram_from_an_address_and_port_two_peers_have_may_be_from_either() {
    let peers =
        [("inet", "192.0.2.1:10096"), ("hb1bbs", "192.0.2.3:93"), ("f6bvp", "192.0.2.1:10096")];
    assert_eq!(peers_at("192.0.2.1:10096", &peers), ["inet", "f6bvp"]);
}

#[test]
fn a_datagram_from_another_port_of_an_address_two_peers_have_may_be_from_either() {
    let peers = [("kw1u", "192.0.2.1:10093"), ("kw1u-7", "192.0.2.1:10093")];
    assert_eq!(peers_at("192.0.2.1:40001", &peers), ["kw1u", "kw1u-7"]);
}

#[tokio::test]
async fn a_peer_that_sends_from_another_port_is_heard_and_is_sent_to_at_its_own() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let behind_nat = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let ipmodemd = started(&over_udp("127.0.0.1", port_of(&peer)), no_names()).await;
    let mut heard = hearing(&ipmodemd).await;

    behind_nat.send_to(&with_trailer(b"from another port"), receiving_on(&ipmodemd)).await.unwrap();
    let frame = next(&mut heard).await;
    assert_eq!((frame.channel.as_str(), &frame.payload[..]), ("link", &b"from another port"[..]));

    assert!(transmitted(&ipmodemd, &to_n7lem(b"in answer")).await.accepted);
    assert_eq!(received(&peer).await, with_trailer(&to_n7lem(b"in answer")));
}

#[tokio::test]
async fn a_station_is_sent_to_where_it_was_heard_and_what_it_sent_goes_to_no_other_peer() {
    let near = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let far = UdpSocket::bind((loopback(2), 0)).await.unwrap();
    let config = file(&format!(
        r#"
socket "udp" bind udp "127.0.0.1" 0
channel "link" {{
    broadcast "NODES"
    route "*"      udp "udp" "127.0.0.1" {}
    route "hb1bbs" udp "udp" "127.0.0.2" {}
}}
"#,
        port_of(&near),
        port_of(&far),
    ));
    let ipmodemd = started(&config, no_names()).await;
    let mut heard = hearing(&ipmodemd).await;

    let call = ui("KZ2X", "N7LEM", &[]);
    near.send_to(&with_trailer(&call), receiving_on(&ipmodemd)).await.unwrap();
    let frame = next(&mut heard).await;
    assert_eq!((frame.channel.as_str(), &frame.payload[..]), ("link", &call[..]));

    let answer = ui("N7LEM", "KZ2X", &[]);
    let nodes = ui("NODES", "KZ2X", &[]);
    assert!(transmitted(&ipmodemd, &answer).await.accepted);
    assert!(transmitted(&ipmodemd, &nodes).await.accepted);
    assert_eq!(received(&near).await, with_trailer(&answer));
    assert_eq!(received(&near).await, with_trailer(&nodes));
    assert_eq!(received(&far).await, with_trailer(&nodes), "the first frame it is sent");
}

#[tokio::test(start_paused = true)]
async fn two_names_for_one_address_are_sent_one_copy() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let names = Answers::starting(Ok(vec![loopback(1)]));
    let config = file(&format!(
        r#"
socket "udp" bind udp "127.0.0.1" 0
channel "link" {{
    broadcast "NODES"
    route "n3hym" udp "udp" "n3hym.example.net" {port}
    route "n7lem" udp "udp" "127.0.0.1" {port}
}}
"#,
        port = port_of(&peer),
    ));
    let ipmodemd = started(&config, names).await;
    peer_address(&ipmodemd, "link").wait_for(Option::is_some).await.unwrap();

    let [first, second] = [&b"first"[..], b"second"].map(|info| saying("NODES", info));
    assert!(transmitted(&ipmodemd, &first).await.accepted);
    assert!(transmitted(&ipmodemd, &second).await.accepted);
    assert_eq!(received(&peer).await, with_trailer(&first));
    assert_eq!(received(&peer).await, with_trailer(&second));
}

#[tokio::test]
async fn a_frame_for_everyone_is_accepted_when_one_of_two_peers_takes_it() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let config = file(&format!(
        r#"
socket "udp" bind udp "127.0.0.1" 0
socket "tcp0" bind tcp "127.0.0.1" 0
channel "link" {{
    broadcast "NODES"
    route "kw1u"  tcp listen "tcp0" "127.0.0.1"
    route "n7lem" udp "udp" "127.0.0.1" {}
}}
"#,
        port_of(&peer),
    ));
    let ipmodemd = started(&config, no_names()).await;

    let nodes = ui("NODES", "KZ2X", &[]);
    assert!(transmitted(&ipmodemd, &nodes).await.accepted);
    assert_eq!(received(&peer).await, with_trailer(&nodes));
}

#[derive(Debug, PartialEq, Eq)]
struct Delivered {
    inet: Vec<Vec<u8>>,
    f6bvp: Vec<Vec<u8>>,
}

fn delivered_on(frames: &mut broadcast::Receiver<modem::Frame>) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| frames.try_recv().ok()).map(|frame| frame.payload.to_vec()).collect()
}

async fn delivered_from_a_shared_address(
    inet_route: &str,
    f6bvp_route: &str,
    datagrams: &[Vec<u8>],
) -> Delivered {
    let shared = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let last = UdpSocket::bind((loopback(2), 0)).await.unwrap();
    let config = file(&format!(
        r#"
socket "udp" bind udp "127.0.0.1" 0
channel "inet"  {{ route "{inet_route}" udp "udp" "127.0.0.1" {shared}; }}
channel "f6bvp" {{ route "{f6bvp_route}" udp "udp" "127.0.0.1" {shared}; }}
channel "last"  {{ route "kw1u" udp "udp" "127.0.0.2" {last}; }}
"#,
        shared = port_of(&shared),
        last = port_of(&last),
    ));
    let ipmodemd = started(&config, no_names()).await;
    let [mut inet, mut f6bvp, mut on_last] = ["inet", "f6bvp", "last"]
        .map(|channel| ipmodemd.channels[channel].reception.received.subscribe());

    let at = receiving_on(&ipmodemd);
    for datagram in datagrams {
        shared.send_to(datagram, at).await.unwrap();
    }
    last.send_to(&with_trailer(&ui("KZ2X", "N7LEM", &[])), at).await.unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), on_last.recv()).await;
    assert_eq!(ended.expect("the last frame is heard").unwrap().payload, ui("KZ2X", "N7LEM", &[]));
    Delivered { inet: delivered_on(&mut inet), f6bvp: delivered_on(&mut f6bvp) }
}

#[tokio::test]
async fn a_frame_from_an_address_two_channels_have_is_heard_where_its_sender_is_named_best() {
    let from_5 = ui("KZ2X", "F6BVP-5", &[]);
    let from_11 = ui("KZ2X", "F6BVP-11", &[]);
    let datagrams = [&from_5, &from_11].map(|frame| with_trailer(frame));
    let expected = Delivered { inet: vec![from_5], f6bvp: vec![from_11] };
    assert_eq!(delivered_from_a_shared_address("F6BVP-5", "F6BVP", &datagrams).await, expected);
}

#[tokio::test]
async fn a_repeated_frame_from_a_shared_address_is_heard_where_its_last_digipeaters_frames_are() {
    let by_5 = ui("KZ2X", "F6BVP-11", &[("F6BVP-5", true), ("KW1U", false)]);
    let by_11 = ui("KZ2X", "F6BVP-5", &[("F6BVP-5", true), ("F6BVP-11", true)]);
    let not_yet = ui("KZ2X", "F6BVP-11", &[("F6BVP-5", false)]);
    let datagrams = [&by_5, &by_11, &not_yet].map(|frame| with_trailer(frame));
    let expected = Delivered { inet: vec![by_5], f6bvp: vec![by_11, not_yet] };
    assert_eq!(delivered_from_a_shared_address("F6BVP-5", "F6BVP", &datagrams).await, expected);
}

#[tokio::test]
async fn what_no_route_at_a_shared_address_names_is_heard_on_no_channel() {
    let datagrams = [
        with_trailer(&ui("KZ2X", "KY2D", &[])),
        with_trailer(&ui("KZ2X", "F6BVP-5", &[("KY2D", true)])),
        with_trailer(&arngll(ham("KZ2X"), "F6BVP", None)),
        with_trailer(b"\xff\xff\xff\xff\xff"),
        ui("KZ2X", "F6BVP-5", &[]),
        with_trailer(b"1234567"),
    ];
    let nothing = Delivered { inet: vec![], f6bvp: vec![] };
    assert_eq!(delivered_from_a_shared_address("F6BVP-5", "F6BVP", &datagrams).await, nothing);
}

#[tokio::test]
async fn a_route_that_names_no_station_hears_what_the_others_at_a_shared_address_do_not_name() {
    let from_5 = ui("KZ2X", "F6BVP-5", &[]);
    let from_ky2d = ui("KZ2X", "KY2D", &[]);
    let over_arngll = arngll(ham("KZ2X"), "F6BVP", None);
    let datagrams = [&from_5, &from_ky2d, &over_arngll].map(|frame| with_trailer(frame));
    let expected = Delivered { inet: vec![from_ky2d, over_arngll], f6bvp: vec![from_5] };
    assert_eq!(delivered_from_a_shared_address("*", "F6BVP", &datagrams).await, expected);
}

#[tokio::test]
async fn a_channel_that_has_an_address_alone_hears_every_station_there() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let config = file(&format!(
        r#"
socket "udp" bind udp "127.0.0.1" 0
channel "link" {{
    route "F6BVP-5" udp "udp" "127.0.0.1" {port}
    route "KW1U"    udp "udp" "127.0.0.1" {port}
}}
"#,
        port = port_of(&peer),
    ));
    let ipmodemd = started(&config, no_names()).await;
    let mut heard = hearing(&ipmodemd).await;
    let from_ky2d = ui("KZ2X", "KY2D", &[]);
    peer.send_to(&with_trailer(&from_ky2d), receiving_on(&ipmodemd)).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, from_ky2d);
}

#[test]
fn a_file_and_a_port_file_are_taken_together() {
    let args = parsed(&["/etc/urf/ipmodemd.kdl", "--port-file=/run/ipmodemd.ports"]).unwrap();
    assert_eq!(args.file, std::path::Path::new("/etc/urf/ipmodemd.kdl"));
    assert_eq!(args.port_file.as_deref(), Some(camino::Utf8Path::new("/run/ipmodemd.ports")));
}

#[test]
fn a_file_is_needed() {
    for arguments in [&[][..], &["--check"], &["--port-file=/run/ipmodemd.ports"]] {
        let refused = parsed(arguments).err().map(|e| e.kind());
        assert_eq!(refused, Some(ErrorKind::MissingRequiredArgument), "{arguments:?}");
    }
}

#[test]
fn a_channel_and_what_goes_with_it_cannot_be_given_by_options() {
    for option in [
        "--listen=/run/ipmodemd.sock",
        "--bind=0.0.0.0:10093",
        "--peer=link=192.0.2.1:10093",
        "--tcp-connect=link=192.0.2.1:10093",
        "--tcp-listen=link=127.0.0.1:10093",
        "--kiss-listen=link=127.0.0.1:10093",
        "--mtu=330",
    ] {
        let refused = parsed(&["/etc/urf/ipmodemd.kdl", option]).err().map(|e| e.kind());
        assert_eq!(refused, Some(ErrorKind::UnknownArgument), "{option}");
    }
}

#[tokio::test]
async fn a_frame_goes_to_the_route_named_for_its_station_and_to_no_other() {
    let kw1u = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let hb1bbs = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let config = file(&format!(
        r#"
socket "udp" bind udp "127.0.0.1" 0
channel "link" {{
    broadcast "NODES"
    route "kw1u"   udp "udp" "127.0.0.1" {kw1u}
    route "n7lem"  udp "udp" "127.0.0.1" {kw1u}
    route "hb1bbs" udp "udp" "127.0.0.1" {hb1bbs}
}}
"#,
        kw1u = port_of(&kw1u),
        hb1bbs = port_of(&hb1bbs),
    ));
    let ipmodemd = started(&config, no_names()).await;

    let frames = ["KW1U-7", "HB1BBS", "N7LEM", "NODES"].map(|dst| ui(dst, "KZ2X", &[]));
    for frame in &frames {
        assert!(transmitted(&ipmodemd, frame).await.accepted);
    }
    let [to_kw1u, to_hb1bbs, to_n7lem, nodes] = frames.map(|frame| with_trailer(&frame));
    assert_eq!(received(&kw1u).await, to_kw1u);
    assert_eq!(received(&kw1u).await, to_n7lem);
    assert_eq!(received(&kw1u).await, nodes);
    assert_eq!(received(&hb1bbs).await, to_hb1bbs);
    assert_eq!(received(&hb1bbs).await, nodes);
}

#[tokio::test]
async fn a_frame_for_a_station_neither_named_nor_heard_is_refused_and_reaches_no_peer() {
    let kw1u = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let hb1bbs = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let config = file(&format!(
        r#"
socket "udp" bind udp "127.0.0.1" 0
channel "link" {{
    broadcast "NODES" "QST"
    route "kw1u"   udp "udp" "127.0.0.1" {}
    route "hb1bbs" udp "udp" "127.0.0.1" {}
}}
"#,
        port_of(&kw1u),
        port_of(&hb1bbs),
    ));
    let ipmodemd = started(&config, no_names()).await;

    let unknown = [SABM, SABME, I, DISC, b"\x03\xf0hi"];
    for frame in unknown.map(|rest| frame("1RNHUB", "KZ2X-15", &[], rest)) {
        let answer = transmitted(&ipmodemd, &frame).await;
        let error = "no route names 1RNHUB and it has not been heard".to_owned();
        assert_eq!(answer, modem::TransmitResponse { no_route: true, ..refused(error) });
    }
    let answer = transmitted(&ipmodemd, &frame("NODES", "KZ2X-15", &[], SABME)).await;
    let error = "no route names NODES and it has not been heard".to_owned();
    assert_eq!(answer, modem::TransmitResponse { no_route: true, ..refused(error) });

    let qst = ui("QST", "KZ2X", &[]);
    assert!(transmitted(&ipmodemd, &qst).await.accepted);
    assert_eq!(received(&kw1u).await, with_trailer(&qst), "the first frame it is sent");
    assert_eq!(received(&hb1bbs).await, with_trailer(&qst), "the first frame it is sent");
}

#[tokio::test]
async fn a_socket_of_every_address_sends_and_receives_in_both_families_on_one_port() {
    let ipv4 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let ipv6 = UdpSocket::bind("[::1]:0").await.unwrap();
    let config = file(&format!(
        r#"
socket "udp" bind udp "*" 0
channel "link" {{
    broadcast "NODES"
    route "kw1u"  udp "udp" "127.0.0.1" {}
    route "n7lem" udp "udp" "::1" {}
}}
"#,
        ipv4.local_addr().unwrap().port(),
        ipv6.local_addr().unwrap().port(),
    ));
    let ipmodemd = started(&config, no_names()).await;
    let mut heard = hearing(&ipmodemd).await;
    let port = receiving_on(&ipmodemd).port();

    ipv4.send_to(&with_trailer(b"over IPv4"), (loopback(1), port)).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, b"over IPv4".to_vec());
    ipv6.send_to(&with_trailer(b"over IPv6"), (Ipv6Addr::LOCALHOST, port)).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, b"over IPv6".to_vec());

    let nodes = ui("NODES", "KZ2X", &[]);
    assert!(transmitted(&ipmodemd, &nodes).await.accepted);
    assert_eq!(received(&ipv4).await, with_trailer(&nodes));
    assert_eq!(received(&ipv6).await, with_trailer(&nodes));
}

#[tokio::test]
async fn receiving_ends_with_the_error_the_socket_gives() {
    let (unix, far) = std::os::unix::net::UnixDatagram::pair().unwrap();
    unix.set_nonblocking(true).unwrap();
    let socket = std::net::UdpSocket::from(std::os::fd::OwnedFd::from(unix));
    let socket = Arc::new(UdpSocket::from_std(socket).unwrap());
    far.send(b"from no Internet address").unwrap();

    let ipmodemd = started(&over_udp("127.0.0.1", 10093), no_names()).await;
    let receiving = ipmodemd.receive(0, socket);
    let stopped = tokio::time::timeout(Duration::from_secs(5), receiving).await;
    let error: anyhow::Error = stopped.expect("receiving ends");
    assert_eq!(format!("{error:#}"), "cannot receive datagrams: invalid argument");
}

#[tokio::test(start_paused = true)]
async fn a_name_gives_a_socket_of_every_address_the_first_address_of_a_family_it_could_bind() {
    let config = file(
        r#"
socket "udp" bind udp "*" 0
channel "link" { route "n3hym" udp "udp" "n3hym.example.net" 10093; }
"#,
    );
    let ipv4_alone = Bind::One((loopback(1), 0).into());
    let socket = Socket { name: "udp".into(), bind: ipv4_alone };
    let sockets = Sockets::bind(&[socket], &[]).unwrap();
    let names = Answers::starting(Ok(vec![Ipv6Addr::LOCALHOST.into(), loopback(1)]));
    let ipmodemd = started_on(sockets, &config, names).await;

    let mut address = peer_address(&ipmodemd, "link");
    let found = *address.wait_for(Option::is_some).await.unwrap();
    assert_eq!(found, Some(SocketAddr::new(loopback(1), 10093)));
}

async fn calling(from: IpAddr, to: SocketAddr) -> TcpStream {
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind((from, 0).into()).unwrap();
    socket.connect(to).await.unwrap()
}

#[tokio::test]
async fn a_tcp_peer_is_known_by_the_address_it_connects_from() {
    let config = file(
        r#"
socket "tcp0" bind tcp "127.0.0.1" 0
channel "tcp"  { route "kw1u"  tcp listen  "tcp0" "127.0.0.1"; }
channel "kiss" { route "n7lem" kiss listen "tcp0" "n3hym.example.net"; }
"#,
    );
    let ipmodemd = started(&config, Answers::starting(Ok(vec![loopback(9), loopback(2)]))).await;
    let at = ipmodemd.listeners.at("socket.tcp0").unwrap();
    let mut heard = hearing(&ipmodemd).await;

    let mut kw1u = calling(loopback(1), at).await;
    kw1u.write_all(&fended(&Framing::Trailer.body(b"from KW1U"))).await.unwrap();
    let frame = next(&mut heard).await;
    assert_eq!((frame.channel.as_str(), &frame.payload[..]), ("tcp", &b"from KW1U"[..]));

    let mut n7lem = calling(loopback(2), at).await;
    n7lem.write_all(&fended(&Framing::Kiss.body(b"from N7LEM"))).await.unwrap();
    let frame = next(&mut heard).await;
    assert_eq!((frame.channel.as_str(), &frame.payload[..]), ("kiss", &b"from N7LEM"[..]));

    let mut nobody = calling(loopback(3), at).await;
    let closed = tokio::time::timeout(Duration::from_secs(5), nobody.read(&mut [0; 1])).await;
    assert_eq!(closed.expect("the connection is closed").unwrap(), 0);
}

async fn read_exactly(stream: &mut TcpStream, expected: &[u8]) {
    let mut read = vec![0; expected.len()];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut read))
        .await
        .expect("the peer is sent a frame")
        .unwrap();
    assert_eq!(read, expected);
}

#[tokio::test]
async fn a_newer_connection_of_a_tcp_peer_takes_the_place_of_the_one_being_served() {
    let config = file(
        r#"
socket "tcp0" bind tcp "127.0.0.1" 0
channel "link" { route "kw1u" tcp listen "tcp0" "127.0.0.1"; }
"#,
    );
    let ipmodemd = started(&config, no_names()).await;
    let at = ipmodemd.listeners.at("socket.tcp0").unwrap();
    let mut heard = hearing(&ipmodemd).await;

    let mut older = calling(loopback(1), at).await;
    older.write_all(&fended(&Framing::Trailer.body(b"from the older"))).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, b"from the older".to_vec());

    let mut newer = calling(loopback(1), at).await;
    newer.write_all(&fended(&Framing::Trailer.body(b"from the newer"))).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, b"from the newer".to_vec());

    let to_the_newer = saying("KW1U", b"to the newer");
    assert!(transmitted(&ipmodemd, &to_the_newer).await.accepted);
    read_exactly(&mut newer, &fended(&Framing::Trailer.body(&to_the_newer))).await;

    let mut left = Vec::new();
    let closed = tokio::time::timeout(Duration::from_secs(5), older.read_to_end(&mut left)).await;
    closed.expect("the older connection is closed").unwrap();
    assert_eq!(left, b"");
}

#[tokio::test]
async fn a_newer_connection_is_served_when_the_older_one_reads_nothing() {
    let config = file(
        r#"
mtu 60001
socket "tcp0" bind tcp "127.0.0.1" 0
channel "link" { route "n7lem" kiss listen "tcp0" "127.0.0.1"; }
"#,
    );
    let ipmodemd = started(&config, no_names()).await;
    let at = ipmodemd.listeners.at("socket.tcp0").unwrap();
    let mut heard = hearing(&ipmodemd).await;

    let mut older = calling(loopback(1), at).await;
    older.write_all(&fended(&Framing::Kiss.body(b"from the older"))).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, b"from the older".to_vec());
    let refused = loop {
        let answer = transmitted(&ipmodemd, &to_n7lem_of(60_000)).await;
        if !answer.accepted {
            break answer.error;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    };
    assert_eq!(refused, "the TCP peer is not keeping up");

    let mut newer = calling(loopback(1), at).await;
    newer.write_all(&fended(&Framing::Kiss.body(b"from the newer"))).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, b"from the newer".to_vec());
    let to_the_newer = to_n7lem(b"to the newer");
    assert!(transmitted(&ipmodemd, &to_the_newer).await.accepted);
    read_exactly(&mut newer, &fended(&Framing::Kiss.body(&to_the_newer))).await;
}

#[tokio::test]
async fn a_frame_is_refused_once_the_tcp_peers_connection_has_ended() {
    let ipmodemd = started(&listening_over_tcp(), no_names()).await;
    let at = ipmodemd.listeners.at("socket.tcp0").unwrap();
    let mut heard = hearing(&ipmodemd).await;

    let mut peer = calling(loopback(1), at).await;
    peer.write_all(&fended(&Framing::Trailer.body(b"from the peer"))).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, b"from the peer".to_vec());
    drop(peer);
    tokio::time::timeout(Duration::from_secs(5), async {
        while connected(&ipmodemd) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the connection ends");

    let answer = transmitted(&ipmodemd, &to_n7lem(b"too late")).await;
    assert_eq!((answer.accepted, answer.error.as_str()), (false, "the TCP peer is not connected"));
}

fn assert_ended_after_ninety_seconds(stream: &TcpStream) {
    assert!(sockopt::socket_keepalive(stream).unwrap());
    assert_eq!(sockopt::tcp_keepidle(stream).unwrap(), Duration::from_secs(30));
    assert_eq!(sockopt::tcp_keepintvl(stream).unwrap(), Duration::from_secs(15));
    assert_eq!(sockopt::tcp_user_timeout(stream).unwrap(), 90_000);
}

#[tokio::test]
async fn tcp_ends_an_accepted_connection_whose_peer_has_been_gone_for_ninety_seconds() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let (connections, mut accepted) = mpsc::channel(1);
    let expected = [Expected { caller: config::Caller::Anyone, connections }];
    tokio::spawn(accept(listener, Arc::new(expected), no_names()));

    let _peer = TcpStream::connect(at).await.unwrap();
    let stream = tokio::time::timeout(Duration::from_secs(5), accepted.recv()).await;
    assert_ended_after_ninety_seconds(&stream.expect("a connection in time").unwrap());
}

#[tokio::test]
async fn tcp_ends_a_connection_ipmodemd_made_whose_peer_has_been_gone_for_ninety_seconds() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = Address::Ip(listener.local_addr().unwrap());
    let mut connecting = Connecting::To { peer, names: no_names(), first_frame: None };
    assert_ended_after_ninety_seconds(&connecting.next().await.unwrap());
}

const OPEN: &str = r#"
socket "udp" bind udp "*" 0
channel "link" { broadcast "NODES"; route "*" udp "udp" "*"; }
"#;

#[tokio::test]
async fn a_strangers_frame_is_heard_and_answered_in_either_family() {
    let ipmodemd = started(&file(OPEN), no_names()).await;
    let mut heard = hearing(&ipmodemd).await;
    let port = receiving_on(&ipmodemd).port();
    let n7lem = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let vk2dot = UdpSocket::bind("[::1]:0").await.unwrap();

    let called = ui("KZ2X", "N7LEM", &[]);
    n7lem.send_to(&with_trailer(&called), (loopback(1), port)).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, called);
    let called = ui("KZ2X", "VK2DOT", &[]);
    vk2dot.send_to(&with_trailer(&called), (Ipv6Addr::LOCALHOST, port)).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, called);

    let frames = ["N7LEM", "VK2DOT", "NODES"].map(|dst| ui(dst, "KZ2X", &[]));
    for frame in &frames {
        assert!(transmitted(&ipmodemd, frame).await.accepted);
    }
    let [to_n7lem, to_vk2dot, nodes] = frames.map(|frame| with_trailer(&frame));
    assert_eq!(received(&n7lem).await, to_n7lem);
    assert_eq!(received(&n7lem).await, nodes);
    assert_eq!(received(&vk2dot).await, to_vk2dot);
    assert_eq!(received(&vk2dot).await, nodes);
}

#[tokio::test]
async fn a_strangers_frame_is_dropped_on_a_socket_with_no_route_from_anywhere() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let stranger = UdpSocket::bind((loopback(2), 0)).await.unwrap();
    let ipmodemd = started(&over_udp("127.0.0.1", port_of(&peer)), no_names()).await;
    let mut heard = hearing(&ipmodemd).await;

    let at = receiving_on(&ipmodemd);
    stranger.send_to(&with_trailer(b"from a stranger"), at).await.unwrap();
    peer.send_to(&with_trailer(b"from the peer"), at).await.unwrap();
    assert_eq!(next(&mut heard).await.payload, b"from the peer".to_vec());
}

#[tokio::test(start_paused = true)]
async fn a_channel_of_strangers_has_nobody_to_send_to_before_one_is_heard_and_after_an_hour() {
    let ipmodemd = started(&file(OPEN), no_names()).await;
    let mut heard = hearing(&ipmodemd).await;
    let nodes = ui("NODES", "KZ2X", &[]);
    let nobody = (false, "the channel has no address to send to".to_owned());
    let answer = transmitted(&ipmodemd, &nodes).await;
    assert_eq!((answer.accepted, answer.error), nobody);

    let stranger = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let at = (loopback(1), receiving_on(&ipmodemd).port());
    stranger.send_to(&with_trailer(&ui("KZ2X", "N7LEM", &[])), at).await.unwrap();
    heard.next().await.unwrap().unwrap();
    assert!(transmitted(&ipmodemd, &nodes).await.accepted);

    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    let answer = transmitted(&ipmodemd, &nodes).await;
    assert_eq!((answer.accepted, answer.error), nobody);
}

#[tokio::test]
async fn a_connection_from_anywhere_is_taken_by_the_route_from_anywhere() {
    let config = file(
        r#"
socket "tcp0" bind tcp "127.0.0.1" 0
channel "kw1u" { route "kw1u" tcp listen  "tcp0" "127.0.0.1"; }
channel "kiss" { route "*"    kiss listen "tcp0" "*"; }
"#,
    );
    let ipmodemd = started(&config, no_names()).await;
    let at = ipmodemd.listeners.at("socket.tcp0").unwrap();
    let mut heard = hearing(&ipmodemd).await;

    let mut stranger = calling(loopback(2), at).await;
    stranger.write_all(&fended(&Framing::Kiss.body(b"from a stranger"))).await.unwrap();
    let frame = next(&mut heard).await;
    assert_eq!((frame.channel.as_str(), &frame.payload[..]), ("kiss", &b"from a stranger"[..]));

    let mut kw1u = calling(loopback(1), at).await;
    kw1u.write_all(&fended(&Framing::Trailer.body(b"from KW1U"))).await.unwrap();
    let frame = next(&mut heard).await;
    assert_eq!((frame.channel.as_str(), &frame.payload[..]), ("kw1u", &b"from KW1U"[..]));
}

#[test]
fn a_host_name_is_the_same_in_any_case() {
    assert_eq!("KW1U.net".parse::<HostName>(), "kw1u.net".parse::<HostName>());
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
        prop_oneof![Just(Framing::Trailer), Just(Framing::Kiss), Just(Framing::Xaxtcp)]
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
                stream.extend_from_slice(&framing.on_stream(&framing.body(frame)).unwrap());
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
