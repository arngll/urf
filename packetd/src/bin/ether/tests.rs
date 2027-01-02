// SPDX-License-Identifier: ISC

use super::*;
use bytes::Bytes;
use tokio::time::Instant;

#[test]
fn a_frame_is_heard_on_its_channel_and_on_those_linked_to_it_as_theirs() {
    let names = ["2m".to_owned(), "70cm".to_owned(), "23cm".to_owned()];
    let links = [("2m".to_owned(), "70cm".to_owned())];
    let channels = Channels::new(&names, &[], &[], &[], &links, Duration::ZERO).unwrap();
    assert_eq!(channels.audience("2m").collect::<Vec<_>>(), vec!["2m", "70cm"]);
    assert_eq!(channels.audience("70cm").collect::<Vec<_>>(), vec!["70cm", "2m"]);
    assert_eq!(channels.audience("23cm").collect::<Vec<_>>(), vec!["23cm"]);

    let mut on_70cm = channels.named("70cm").unwrap().listeners.subscribe();
    let mut on_23cm = channels.named("23cm").unwrap().listeners.subscribe();
    channels.deliver(&OnAir {
        from: Connection::from(1),
        frame: modem::Frame {
            channel: "2m".into(),
            modulation: 0,
            framing: 0,
            payload: Bytes::from_static(&[1, 2, 3]),
            signal: None,
            timestamp_ns: 0,
        },
    });
    let heard = on_70cm.try_recv().expect("heard through the link");
    assert_eq!(heard.frame.channel, "70cm", "heard as the listener's own channel");
    assert_eq!(heard.frame.payload, vec![1, 2, 3]);
    assert!(on_23cm.try_recv().is_err(), "23cm is not linked");
}

#[tokio::test(start_paused = true)]
async fn frames_on_the_air_hold_the_carrier_up_and_a_shorter_wait_overtakes_a_longer_one() {
    let names = ["2m".to_owned()];
    let channels = Channels::new(&names, &[], &[], &[], &[], Duration::ZERO).unwrap();
    let ether = Ether::new(channels, 1);
    let channel = ether.channels.named("2m").unwrap();
    let mut heard = channel.listeners.subscribe();
    let mut carrier = channel.carrier.subscribe();
    let frame = |byte: u8| OnAir {
        from: Connection::from(1),
        frame: modem::Frame {
            channel: "2m".into(),
            modulation: 0,
            framing: 0,
            payload: Bytes::from(vec![byte]),
            signal: None,
            timestamp_ns: 0,
        },
    };
    let start = Instant::now();
    ether.deliver_after(channel, frame(1), Duration::from_millis(80));
    ether.deliver_after(channel, frame(2), Duration::from_millis(20));
    carrier.changed().await.unwrap();
    assert!(*carrier.borrow_and_update(), "up while frames wait");
    let mut order = Vec::new();
    for _ in 0..2 {
        order.push(heard.recv().await.unwrap().frame.payload[0]);
    }
    assert_eq!(order, vec![2, 1], "the shorter wait arrives first");
    assert!(start.elapsed() >= Duration::from_millis(80), "not before its wait");
    carrier.changed().await.unwrap();
    assert!(!*carrier.borrow_and_update(), "down once the air is clear");
    ether.deliver_after(channel, frame(3), Duration::ZERO);
    assert_eq!(heard.recv().await.unwrap().frame.payload, vec![3], "delivered now");
    assert!(!*carrier.borrow(), "nothing waited, so the carrier stayed down");
}

fn on(channel: &str, byte: u8) -> modem::TransmitRequest {
    modem::TransmitRequest {
        channel: channel.into(),
        modulation: 0,
        framing: 0,
        payload: Bytes::from(vec![byte]),
        skip_persistence: false,
        longest_wait_ns: None,
    }
}

#[tokio::test]
async fn a_frame_that_may_not_wait_at_all_is_not_delivered_and_is_answered_too_late() {
    let names = ["2m".to_owned()];
    let channels = Channels::new(&names, &[], &[], &[], &[], Duration::ZERO).unwrap();
    let ether = Ether::new(channels, 1);
    let mut heard = ether.channels.named("2m").unwrap().listeners.subscribe();
    let waiting =
        |longest_wait_ns, byte| modem::TransmitRequest { longest_wait_ns, ..on("2m", byte) };
    let from = Connection::from(1);
    assert_eq!(ether.transmit_from(from, waiting(Some(0), 1)), too_late());
    assert_eq!(ether.transmit_from(from, waiting(Some(1), 2)), accepted());
    assert_eq!(heard.try_recv().unwrap().frame.payload, vec![2]);
}

#[tokio::test]
async fn the_frames_of_a_stream_are_answered_in_order_and_a_refused_one_does_not_end_it() {
    let names = ["2m".to_owned()];
    let channels = Channels::new(&names, &[], &[], &[], &[], Duration::ZERO).unwrap();
    let mut heard = channels.named("2m").unwrap().listeners.subscribe();
    let bound = listen::bind(&"127.0.0.1:0".parse().unwrap()).await.unwrap();
    let address = format!("http://{}", bound.at().unwrap()).parse().unwrap();
    let router =
        tonic::transport::Server::builder().add_service(ModemServer::new(Ether::new(channels, 1)));
    tokio::spawn(listen::serve(bound.incoming(), router));

    let mut client = modem::modem_client::ModemClient::new(urf::dial::dial_lazy(&address));
    let frames = tokio_stream::iter([on("2m", 1), on("70cm", 2), on("2m", 3)]);
    let results = client.transmit(frames).await.unwrap().into_inner();
    let results: Vec<_> = results.map(Result::unwrap).collect().await;
    let refusal = refused("unknown channel: '70cm'".to_owned());
    assert_eq!(results, [accepted(), refusal, accepted()]);
    assert_eq!(heard.recv().await.unwrap().frame.payload, vec![1]);
    assert_eq!(heard.recv().await.unwrap().frame.payload, vec![3]);
}

#[tokio::test]
async fn what_a_station_transmits_is_heard_by_the_others_and_not_by_itself() {
    let names = ["2m".to_owned()];
    let channels = Channels::new(&names, &[], &[], &[], &[], Duration::ZERO).unwrap();
    let ether = Ether::new(channels, 1);
    let listening = |connection: u64| {
        let mut request = Request::new(modem::ReceiveRequest {});
        request.extensions_mut().insert(Connection::from(connection));
        request
    };
    let mut one = ether.receive_frames(listening(1)).await.unwrap().into_inner();
    let mut two = ether.receive_frames(listening(2)).await.unwrap().into_inner();

    let transmitted = ether.transmit_from(Connection::from(1), on("2m", 7));
    assert_eq!(transmitted, accepted());

    assert_eq!(two.next().await.unwrap().unwrap().payload, vec![7], "the other station hears it");
    assert!(
        tokio::time::timeout(Duration::from_millis(100), one.next()).await.is_err(),
        "the one that transmitted does not hear itself"
    );
}

#[test]
fn a_share_is_a_named_number_from_zero_to_one() {
    assert_eq!(parse_share("2m=0.25"), Ok(("2m".to_owned(), 0.25)));
    assert_eq!(parse_share("2m=0"), Ok(("2m".to_owned(), 0.0)));
    assert_eq!(parse_share("2m=1"), Ok(("2m".to_owned(), 1.0)));
    assert_eq!(parse_share("2m=1.5"), Err("1.5 is not between 0 and 1".to_owned()));
    assert_eq!(parse_share("0.25"), Err("'0.25' is not channel=p".to_owned()));
}

#[test]
fn a_jitter_is_a_named_number_of_milliseconds() {
    assert_eq!(parse_jitter("2m=60"), Ok(("2m".to_owned(), 60)));
    assert_eq!(
        parse_jitter("2m=soon"),
        Err("'soon' is not a number of milliseconds: invalid digit found in string".to_owned())
    );
}

#[test]
fn a_link_joins_two_different_channels() {
    assert_eq!(parse_link("2m:70cm"), Ok(("2m".to_owned(), "70cm".to_owned())));
    assert_eq!(parse_link("2m"), Err("'2m' is not a:b".to_owned()));
    assert_eq!(parse_link("2m:2m"), Err("'2m:2m' does not link two channels".to_owned()));
    assert_eq!(parse_link(":70cm"), Err("':70cm' does not link two channels".to_owned()));
}

#[test]
fn a_relay_is_a_channel_a_listening_address_and_two_peers() {
    let relay = parse_udp("2m=127.0.0.1:9000,127.0.0.1:9001,127.0.0.1:9002").unwrap();
    assert_eq!(relay.channel, "2m");
    assert_eq!(relay.listen, "127.0.0.1:9000".parse().unwrap());
    assert_eq!(relay.peers, ["127.0.0.1:9001".parse().unwrap(), "127.0.0.1:9002".parse().unwrap()]);
    assert_eq!(
        parse_udp("2m=127.0.0.1:9000,127.0.0.1:9001").unwrap_err(),
        "'127.0.0.1:9000,127.0.0.1:9001' is not listen,a,b"
    );
    assert_eq!(
        parse_udp("2m=here,127.0.0.1:9001,127.0.0.1:9002").unwrap_err(),
        "'here' is not the listen address: invalid socket address syntax"
    );
}

#[test]
fn the_channels_are_named_in_order() {
    let names = ["70cm".to_owned(), "2m".to_owned()];
    let channels = Channels::new(&names, &[], &[], &[], &[], Duration::ZERO).unwrap();
    assert_eq!(channels.names(), vec!["2m".to_owned(), "70cm".to_owned()]);
}
