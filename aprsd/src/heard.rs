// SPDX-License-Identifier: ISC

use std::time::Duration;

use backoff::ExponentialBackoff;
use backoff::backoff::Backoff as _;
use packet_api::RecvMsgRequest;
use packet_api::packet_client::PacketClient;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tonic::Status;
use tonic::transport::Channel;

use crate::task::{Gone, Handle};

pub(crate) const FIRST_RETRY: Duration = Duration::from_millis(100);
pub(crate) const LONGEST_RETRY: Duration = Duration::from_secs(30);

pub(crate) fn spawn(
    sessions: PacketClient<Channel>,
    request: RecvMsgRequest,
    handle: Handle,
    backoff: ExponentialBackoff,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        cancel.run_until_cancelled(hear(sessions, request, handle, backoff)).await;
    })
}

async fn hear(
    mut sessions: PacketClient<Channel>,
    request: RecvMsgRequest,
    handle: Handle,
    mut backoff: ExponentialBackoff,
) {
    while let Ok(status) = subscribe(&mut sessions, &request, &handle, &mut backoff).await {
        tracing::warn!("APRS hears nothing until the engine is back: {}", status.message());
        tokio::time::sleep(backoff.next_backoff().unwrap_or(backoff.max_interval)).await;
    }
}

async fn subscribe(
    sessions: &mut PacketClient<Channel>,
    request: &RecvMsgRequest,
    handle: &Handle,
    backoff: &mut ExponentialBackoff,
) -> Result<Status, Gone> {
    let mut messages = match sessions.recv_msg(request.clone()).await {
        Ok(reply) => reply.into_inner(),
        Err(status) => return Ok(status),
    };
    backoff.reset();
    loop {
        match messages.message().await {
            Ok(Some(message)) => handle.heard(message).await?,
            Ok(None) => return Ok(Status::unavailable("the engine ended the stream")),
            Err(status) => return Ok(status),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use backoff::ExponentialBackoff;
    use packet_api::packet_client::PacketClient;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    use crate::fake_packetd::{Engine, Subscription, serve};
    use crate::task::Command;

    const PATIENCE: Duration = Duration::from_secs(10);

    fn quick() -> ExponentialBackoff {
        urf::retry::doubling(Duration::from_millis(10), Duration::from_millis(20))
    }

    fn client(at: &Path) -> PacketClient<tonic::transport::Channel> {
        PacketClient::new(urf::dial::dial_lazy(&format!("unix:{}", at.display())).unwrap())
    }

    fn request() -> packet_api::RecvMsgRequest {
        packet_api::RecvMsgRequest {
            protocols: vec![packet_api::Datagram::Ax25Ui as i32],
            ports: vec!["vhf".into()],
        }
    }

    fn from(call: &str) -> packet_api::Message {
        packet_api::Message {
            port: "vhf".into(),
            addressing: Some(packet_api::message::Addressing::Ax25(packet_api::Ax25Datagram {
                src: Some(packet_api::Station { callsign: call.into(), ssid: 0 }),
                dst: Some(packet_api::Station { callsign: "APRS".into(), ssid: 0 }),
                via: Vec::new(),
                pid: Some(0xF0),
            })),
            payload: b">on the air".to_vec(),
            at_unix_ms: 0,
        }
    }

    async fn next_heard(commands: &mut mpsc::Receiver<Command>) -> packet_api::Message {
        match tokio::time::timeout(PATIENCE, commands.recv()).await {
            Ok(Some(Command::Heard(message))) => message,
            Ok(Some(_)) => panic!("a command that is not a frame heard"),
            Ok(None) => panic!("the mailbox closed"),
            Err(_) => panic!("nothing heard"),
        }
    }

    fn hear(at: &Path) -> (mpsc::Receiver<Command>, CancellationToken) {
        let (tx, commands) = mpsc::channel(4);
        let cancel = CancellationToken::new();
        super::spawn(client(at), request(), crate::task::handle(tx), quick(), cancel.clone());
        (commands, cancel)
    }

    #[tokio::test]
    async fn a_stream_the_engine_ends_is_subscribed_to_again() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("packetd.sock");
        let (engine, mut asked) = Engine::new(
            &["vhf"],
            [Subscription::Ends(from("N7LEM")), Subscription::Holds(from("W1AW"))],
        );
        let _served = serve(&at, engine);
        let (mut commands, _cancel) = hear(&at);
        assert_eq!(next_heard(&mut commands).await, from("N7LEM"));
        assert_eq!(next_heard(&mut commands).await, from("W1AW"));
        assert_eq!(asked.recv().await, Some(request()));
        assert_eq!(asked.recv().await, Some(request()));
    }

    #[tokio::test]
    async fn an_engine_that_restarts_is_heard_again() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("packetd.sock");
        let (first, _) = Engine::new(&["vhf"], [Subscription::Holds(from("N7LEM"))]);
        let served = serve(&at, first);
        let (mut commands, _cancel) = hear(&at);
        assert_eq!(next_heard(&mut commands).await, from("N7LEM"));
        drop(served);
        let (second, mut asked) = Engine::new(&["vhf"], [Subscription::Holds(from("W1AW"))]);
        let _served = serve(&at, second);
        assert_eq!(next_heard(&mut commands).await, from("W1AW"));
        assert_eq!(asked.recv().await, Some(request()));
    }

    #[tokio::test]
    async fn an_engine_not_there_at_first_is_heard_once_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("packetd.sock");
        let (mut commands, _cancel) = hear(&at);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (engine, _) = Engine::new(&["vhf"], [Subscription::Holds(from("N7LEM"))]);
        let _served = serve(&at, engine);
        assert_eq!(next_heard(&mut commands).await, from("N7LEM"));
    }

    #[tokio::test]
    async fn hearing_stops_when_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("packetd.sock");
        let (tx, _commands) = mpsc::channel(4);
        let cancel = CancellationToken::new();
        let hearing =
            super::spawn(client(&at), request(), crate::task::handle(tx), quick(), cancel.clone());
        cancel.cancel();
        assert!(tokio::time::timeout(PATIENCE, hearing).await.is_ok());
    }
}
