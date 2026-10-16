// SPDX-License-Identifier: ISC

use std::sync::Arc;

use bytes::Bytes;
use station_api::v1;
use tokio::sync::mpsc;

use super::Forward;
use urf::mail::Delivery;
use urf::mail::fbb::proposal::{self, Disposition, Kind, Proposal};
use urf::mail::forward::{Command, Handle, Rejection};
use urf::mail::session::TxEntry;
use urf::types::fwd_history::Outcome;
use urf::types::{message, station};

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn delivery(bid: &str) -> Delivery {
    Delivery {
        msg_type: message::Type::Personal,
        from: "VK2DOT".into(),
        dst: message::Columns { to: "N7LEM".into(), at: "WW".into() }.into(),
        bid: message::Bid::new(bid),
        subject: "Hello".into(),
        body: Bytes::from_static(b"body"),
        attachments: Vec::new(),
    }
}

fn entry() -> TxEntry {
    TxEntry {
        proposal: proposal::Message {
            format: Kind::Binary,
            msg_type: message::Type::Bulletin,
            from: "N7LEM".into(),
            to: "WX".into(),
            at_bbs: message::At::new("WW"),
            bid: message::Bid::new("7_N7LEM").unwrap(),
            size: 4,
        },
        msg_id: message::Id(7),
        body: b"rain".to_vec(),
        created: jiff::Timestamp::constant(1_700_000_000, 0),
        subject: "Rain".into(),
    }
}

async fn schedule(mut commands: mpsc::Receiver<Command>, log: mpsc::UnboundedSender<String>) {
    let heard = &log;
    while let Some(command) = commands.recv().await {
        match command {
            Command::ReceiveMessage { delivery, reply } => {
                let _ =
                    heard.send(format!("receive {:?} {:?}", delivery.bid, delivery.dst.columns()));
                let answer = match delivery.bid.as_ref().map(message::Bid::as_str) {
                    Some("1_VK2DOT") => Ok(message::Id(3)),
                    _ => Err(Rejection::DuplicateBid(delivery.bid.clone().unwrap())),
                };
                let _ = reply.send(answer);
            }
            Command::Dispositions { proposals, reply } => {
                let _ = heard.send(format!("dispositions {}", proposals.len()));
                let _ = reply.send(vec![Disposition::Accept, Disposition::Restart(512)]);
            }
            Command::TxQueue { remote, reply } => {
                let _ = heard.send(format!("queue {remote}"));
                let _ = reply.send(Ok(vec![entry()]));
            }
            Command::SessionEnded { remote, destinations, outcome, reply } => {
                let _ = heard.send(format!("ended {remote} {destinations:?} {outcome:?}"));
                let _ = reply.send(());
            }
            Command::ConfirmSent { msg_id, remote } => {
                let _ = heard.send(format!("sent {msg_id} {remote}"));
            }
            _ => {
                let _ = heard.send("other".into());
            }
        }
    }
}

#[tokio::test]
async fn a_session_reaches_the_schedule_through_its_station_socket() {
    let (commands, received) = mpsc::channel(4);
    let (log, mut logged) = mpsc::unbounded_channel();
    tokio::spawn(schedule(received, log));
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    ours.set_nonblocking(true).unwrap();
    let ours = tokio::net::UnixStream::from_std(ours).unwrap();
    let server = tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(v1::forward_server::ForwardServer::new(Forward {
                handle: Handle::new(commands),
            }))
            .serve_with_incoming(tokio_stream::StreamExt::chain(
                tokio_stream::once(Ok::<_, std::io::Error>(ours)),
                tokio_stream::pending(),
            )),
    );
    let socket = urf::station::Socket::over(theirs.into()).await.unwrap();
    let config = Arc::new(urf::test_util::test_config());
    let forward = urf::station::forward::spawn(socket.channel(), config);

    assert_eq!(forward.receive_message(delivery("1_VK2DOT")).await.unwrap(), message::Id(3));
    let refused = forward.receive_message(delivery("2_VK2DOT")).await.unwrap_err();
    assert_eq!(refused.to_string(), "forward: duplicate BID: 2_VK2DOT");
    let proposals = vec![
        Proposal::Message(entry().proposal),
        Proposal::Encapsulated {
            bid: message::Bid::new("8_N7LEM").unwrap(),
            size: 9,
            compressed_size: 5,
        },
    ];
    assert_eq!(
        forward.dispositions(proposals).await.unwrap(),
        [Disposition::Accept, Disposition::Restart(512)]
    );
    assert_eq!(forward.tx_queue(&id("VK2DOT")).await.unwrap(), [entry()]);
    forward.confirm_sent(message::Id(7), id("VK2DOT")).await.unwrap();
    let outcome = Outcome::Delivered { rtt: std::time::Duration::from_secs(2), bytes: 4 };
    forward
        .session_ended(&id("VK2DOT"), vec![message::At::new("WW").unwrap()], outcome)
        .await
        .unwrap();
    server.abort();
    let mut heard = Vec::new();
    while let Ok(line) = logged.try_recv() {
        heard.push(line);
    }
    assert_eq!(
        heard,
        [
            "receive Some(Bid(\"1_VK2DOT\")) Columns { to: \"N7LEM\", at: \"WW\" }",
            "receive Some(Bid(\"2_VK2DOT\")) Columns { to: \"N7LEM\", at: \"WW\" }",
            "dispositions 2",
            "queue VK2DOT",
            "sent 7 VK2DOT",
            "ended VK2DOT [At(\"WW\")] Delivered { rtt: 2s, bytes: 4 }",
        ]
    );
}
