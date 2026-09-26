// SPDX-License-Identifier: MIT

use super::*;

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
    assert_eq!(
        frame_in(&with_trailer(b"1234567")),
        None,
        "nine bytes is a keepalive"
    );
    assert_eq!(frame_in(&[]), None);
}

#[test]
fn fend_and_fesc_are_escaped_on_a_stream_and_read_back_as_themselves() {
    assert_eq!(
        escaped(&[0xC0, 0x41, 0xDB]),
        vec![0xDB, 0xDC, 0x41, 0xDB, 0xDD]
    );
    assert_eq!(
        unescaped(&[0xDB, 0xDC, 0x41, 0xDB, 0xDD]),
        vec![0xC0, 0x41, 0xDB]
    );
}

#[test]
fn a_frame_on_a_stream_is_fend_the_frame_and_its_trailer_fend() {
    assert_eq!(
        fended(&Framing::Trailer.body(b"123456789")),
        b"\xc0123456789\x6e\x90\xc0".to_vec()
    );
}

#[test]
fn frames_read_off_a_stream_are_whole_however_it_arrives() {
    let good = b"\xc0123456789\x6e\x90\xc0";
    let corrupt = b"\xc0123456780\x6e\x90\xc0";
    let stream: Vec<u8> = [&good[..], &corrupt[..], &good[..]].concat();
    for piece in [1, 2, 5, stream.len()] {
        let mut codec = Delimited(Framing::Trailer);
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
fn the_codec_writes_what_it_reads() {
    let mut out = BytesMut::new();
    Delimited(Framing::Trailer)
        .encode(b"123456789", &mut out)
        .unwrap();
    assert_eq!(&out[..], b"\xc0123456789\x6e\x90\xc0");
    assert_eq!(
        Delimited(Framing::Trailer).decode(&mut out).unwrap(),
        Some(b"123456789".to_vec())
    );
    assert_eq!(Delimited(Framing::Trailer).decode(&mut out).unwrap(), None);
}

#[test]
fn a_kiss_data_frame_is_fend_the_port_zero_command_the_frame_fend() {
    assert_eq!(
        fended(&Framing::Kiss.body(b"a\xc0b")),
        b"\xc0\x00a\xdb\xdcb\xc0".to_vec()
    );
}

#[test]
fn only_data_frames_for_port_zero_are_read_off_a_kiss_stream() {
    // TXDELAY, a frame, a frame for port 1, a data frame with nothing
    // in it, and another frame.
    let stream = b"\xc0\x01\x32\xc0\x00first\xc0\xc0\x10other port\xc0\x00\xc0\x00second\xc0";
    let mut src = BytesMut::from(&stream[..]);
    let frames: Vec<_> =
        std::iter::from_fn(|| Delimited(Framing::Kiss).decode(&mut src).unwrap()).collect();
    assert_eq!(frames, vec![b"first".to_vec(), b"second".to_vec()]);
}

#[tokio::test]
async fn a_frame_crosses_two_axudp_peered_over_tcp_each_way() {
    let stream_at = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let unused: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let slave = Axudp::start(
        unused,
        &[(
            "link".into(),
            Reach::Tcp(Side::Listen(stream_at), Framing::Trailer),
        )],
        500,
    )
    .await
    .unwrap();
    let payload = |text: &[u8]| modem::TransmitRequest {
        channel: "link".into(),
        modulation: 0,
        framing: 0,
        payload: Bytes::copy_from_slice(text),
    };
    let early = slave
        .transmit(Request::new(payload(b"too soon")))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        (early.accepted, early.error.as_str()),
        (false, "the TCP peer is not connected")
    );

    let master = Axudp::start(
        unused,
        &[(
            "link".into(),
            Reach::Tcp(Side::Connect(stream_at), Framing::Trailer),
        )],
        500,
    )
    .await
    .unwrap();
    let connected = |axudp: &Axudp| match &axudp.channels["link"].peer {
        Peer::Tcp { connected, .. } => connected.load(Ordering::SeqCst),
        Peer::Udp(_) => false,
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(connected(&slave) && connected(&master)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the two connect");

    let mut at_slave = slave
        .receive_frames(Request::new(modem::ReceiveRequest {}))
        .await
        .unwrap()
        .into_inner();
    let mut at_master = master
        .receive_frames(Request::new(modem::ReceiveRequest {}))
        .await
        .unwrap()
        .into_inner();
    let frame = b"a frame with \xc0 and \xdb in it";
    assert!(
        master
            .transmit(Request::new(payload(frame)))
            .await
            .unwrap()
            .into_inner()
            .accepted
    );
    assert!(
        slave
            .transmit(Request::new(payload(b"and back")))
            .await
            .unwrap()
            .into_inner()
            .accepted
    );
    async fn next(stream: &mut <Arc<Axudp> as Modem>::ReceiveFramesStream) -> modem::Frame {
        tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("a frame is heard")
            .expect("the stream goes on")
            .expect("a frame, not an error")
    }
    let heard = next(&mut at_slave).await;
    assert_eq!(
        (heard.channel.as_str(), heard.payload),
        ("link", Bytes::copy_from_slice(frame))
    );
    let heard = next(&mut at_master).await;
    assert_eq!(heard.payload, b"and back".to_vec());
}

#[tokio::test]
async fn a_frame_transmitted_to_a_peer_is_received_there_as_it_was() {
    let a_udp: SocketAddr = "127.0.0.1:0".parse().unwrap();
    // Bind each first so the other can be told the port.
    let probe_a = UdpSocket::bind(a_udp).await.unwrap();
    let addr_a = probe_a.local_addr().unwrap();
    drop(probe_a);
    let probe_b = UdpSocket::bind(a_udp).await.unwrap();
    let addr_b = probe_b.local_addr().unwrap();
    drop(probe_b);
    let a = Axudp::start(addr_a, &[("link".into(), Reach::Udp(addr_b))], 500)
        .await
        .unwrap();
    let b = Axudp::start(addr_b, &[("link".into(), Reach::Udp(addr_a))], 500)
        .await
        .unwrap();

    let mut heard_at_b = b
        .receive_frames(Request::new(modem::ReceiveRequest {}))
        .await
        .unwrap()
        .into_inner();
    let sent = a
        .transmit(Request::new(modem::TransmitRequest {
            channel: "link".into(),
            modulation: 0,
            framing: 0,
            payload: Bytes::from_static(b"an AX.25 or ARNGLL frame"),
        }))
        .await
        .unwrap()
        .into_inner();
    assert!(sent.accepted, "{}", sent.error);
    let frame = tokio::time::timeout(std::time::Duration::from_secs(5), heard_at_b.next())
        .await
        .expect("the frame should arrive")
        .unwrap()
        .unwrap();
    assert_eq!(frame.channel, "link");
    assert_eq!(frame.payload, b"an AX.25 or ARNGLL frame".to_vec());
    assert_eq!(frame.signal, None);

    let too_big = a
        .transmit(Request::new(modem::TransmitRequest {
            channel: "link".into(),
            modulation: 0,
            framing: 0,
            payload: Bytes::from(vec![0; 499]),
        }))
        .await
        .unwrap()
        .into_inner();
    assert!(!too_big.accepted);
    assert_eq!(
        too_big.error,
        "501 bytes with the trailer, and the peer reads 500"
    );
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
        std::iter::from_fn(|| {
            Delimited(framing)
                .decode(&mut src)
                .expect("decoding reads memory")
        })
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
        fn escaping_is_undone(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
            prop_assert_eq!(unescaped(&escaped(&bytes)), bytes);
        }

        #[test]
        fn frames_on_the_stream_decode_in_order(
            framing in framing(),
            frames in prop::collection::vec(frame(), 1..6),
        ) {
            let mut stream = BytesMut::new();
            for frame in &frames {
                Delimited(framing)
                    .encode(frame.as_slice(), &mut stream)
                    .expect("encoding writes memory");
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
