// SPDX-License-Identifier: ISC

//! Radio session handler — serves over-the-air users via AX.25 or NETROM.
//!
//! Each incoming radio session gets a spawned task that runs a
//! [`session::Session`] backed by a TTY.
//! The TTY handles line editing, echo, and mode switching; the radio
//! transport provides a [`RadioNetworkHandle`](io::RadioNetworkHandle)
//! for output and a bridging task for input.

pub(crate) mod io;

use urf::circuit::Circuit;
use urf::transport::Protocol;
use urf::types::keys::SessionKey;
use urf::types::station;

use crate::session;
use urf::tty;

pub(crate) struct Answered {
    pub key: SessionKey,
    pub remote: station::Id,
    pub circuit: Circuit,
    pub protocol: Protocol,
    pub local_echo: bool,
    pub initial: session::mode::Next,
    pub proven: session::Proven,
}

fn tty_config(terminal: bool, local_echo: bool, initial: &session::mode::Next) -> tty::Config {
    let echo = (terminal && !local_echo).then_some(tty::EchoPolicy::Character);
    let mode =
        if *initial == session::mode::Next::Abtp { tty::Mode::Raw } else { tty::Mode::Cooked };
    let line_ending = if terminal { tty::LineEnding::CrLf } else { tty::LineEnding::Cr };
    tty::Config { echo, line_ending, mode, charset: tty::Charset::Ascii }
}

/// Handle an incoming radio session (L2 uplink or L4 NETROM).
///
/// `initial` is the mode the caller reached:
/// the node, the BBS, chat, or an external program, as the
/// destination callsign decided.
pub(crate) async fn handle_radio_session(machinery: session::mode::Machinery, answered: Answered) {
    let session::mode::Machinery { maker, app_modes, sessions, node_id, max_data_wait, .. } =
        machinery;
    let Answered { key: session_key, remote, circuit, protocol, local_echo, initial, proven } =
        answered;
    let state = session::State::from_key(remote, proven, node_id, session_key, &sessions);

    // Spawn TTY with radio network handle.
    let (sender, reader) = circuit.split();
    let terminal = matches!(protocol, Protocol::Telnet | Protocol::Ssh);
    let hold = if terminal { std::time::Duration::ZERO } else { max_data_wait };
    let network = io::RadioNetworkHandle::new(sender.clone(), state.paclen.clone(), hold);
    let (tty_reader, tty_writer, feed_tx) =
        tty::spawn(tty_config(terminal, local_echo, &initial), network);

    // Bridging task: SessionEvent → TTY feed channel.
    tokio::spawn(io::radio_bridge(reader, feed_tx, tty_writer.clone()));

    // A clone of the write half in the registry is how anything else
    // says something to this session while it waits in a read.
    sessions.tell_through(session_key, std::sync::Arc::new(tty_writer.clone()));

    let io = tty::Tty::new(tty_reader, tty_writer);

    let mut session = session::Session::new(io, state, maker, app_modes, initial);

    // Run the unified command/mode loop.
    session.run().await;

    // Tear down the link.
    let _ = session.tty.flush().await;
    sender.disconnect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;
    use urf::test_util::password_hash;
    use urf::test_util::who;

    use crate::session::mode::MailHandles;

    use crate::session::mode::Maker;

    use crate::session::mode::Next;

    use crate::forward::service::ForwardCommand;

    use crate::forward::service::ForwardHandle;
    use crate::mail::Rejection;
    use bytes::{Bytes, BytesMut};
    use tokio_util::codec::Decoder;
    use urf::circuit::Circuit;
    use urf::circuit::Delimited;
    use urf::circuit::Received;
    use urf::circuit::pair;
    use urf::mail::abtp::Outbound;
    use urf::mail::abtp::outbound::Step;
    use urf::mail::fbb::proposal;
    use urf::mail::fbb::proposal::Kind;
    use urf::mail::protocol::abtp::frame;
    use urf::mail::protocol::abtp::frame::Frame;
    use urf::mail::protocol::abtp::framing;
    use urf::mail::protocol::abtp::handshake;
    use urf::mail::protocol::abtp::handshake::Caller;
    use urf::mail::session::TxEntry;
    use urf::sessions::Origin;
    use urf::sessions::SessionRecord;
    use urf::types::abtp::Key;
    use urf::types::message;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    type Stored = (String, String, String, Vec<u8>);

    /// VK2DOT's station answering an ABTP call from N7LEM, whose
    /// password there is `registered` (or none), with a forward task
    /// that answers every message with `outcome`: the caller's end of
    /// the circuit, the session, and what the task was given.
    async fn vk2dot(
        registered: Option<&str>,
        outcome: impl Fn() -> Result<message::Id, Rejection> + Send + 'static,
    ) -> (Circuit, tokio::task::JoinHandle<()>, tokio::task::JoinHandle<Vec<Stored>>) {
        let mut config = urf::test_util::test_config();
        config.station.id = id("VK2DOT");
        let (ts, _cancel) = crate::test_helpers::spawn_station_with_config(config);
        if let Some(password) = registered {
            ts.identity.set_password(&password_hash(), &who("N7LEM"), password).await.unwrap();
        }
        let (tx, mut rx) = mpsc::channel(4);
        let stored = tokio::spawn(async move {
            let mut got = Vec::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    ForwardCommand::IsPartner { reply, .. } => {
                        let _ = reply.send(true);
                    }
                    ForwardCommand::ReceiveMessage { delivery, reply } => {
                        let _ = reply.send(outcome());
                        got.push((
                            delivery.from.to_string(),
                            delivery.dst.to_string(),
                            delivery.bid.map_or_else(String::new, |bid| bid.to_string()),
                            delivery.body.to_vec(),
                        ));
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            got
        });
        let maker = Maker::with_mail(
            ts.station_view(),
            ts.engine_handles(),
            MailHandles {
                clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
                messages: ts.messages.clone(),
                profiles: ts.profiles.clone(),
                forward: ForwardHandle::new(tx),
                identity: ts.identity.clone(),
            },
        );
        let record = SessionRecord::new(
            id("N7LEM"),
            id("VK2DOT-3"),
            Origin::Circuit(Protocol::Ax25),
            std::time::Instant::now(),
        );
        let key = ts.sessions.insert(record);
        let (near, far) = pair(8);
        let session = tokio::spawn(async move {
            let _ts = ts;
            handle_radio_session(
                session::mode::Machinery {
                    clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(
                        1_700_000_000,
                        0,
                    )),
                    maker,
                    app_modes: _ts.app_modes(),
                    sessions: _ts.sessions.clone(),
                    node_id: id("VK2DOT"),
                    max_data_wait: std::time::Duration::ZERO,
                },
                Answered {
                    key,
                    remote: id("N7LEM"),
                    circuit: near,
                    protocol: Protocol::Ax25,
                    local_echo: false,
                    initial: Next::Abtp,
                    proven: session::Proven::Nothing,
                },
            )
            .await;
        });
        (far, session, stored)
    }

    async fn send(far: &Circuit, frame: Vec<u8>) {
        far.send(Bytes::from(framing::encode(&frame))).await.unwrap();
    }

    async fn next(
        far: &mut Circuit,
        decoder: &mut Delimited<framing::DecodeError>,
        buf: &mut BytesMut,
    ) -> Vec<u8> {
        loop {
            if let Some(frame) = decoder.decode(buf).unwrap() {
                return frame;
            }
            buf.extend_from_slice(&data_of(far.recv().await.unwrap()));
        }
    }

    fn data_of(received: Received) -> Bytes {
        match received {
            Received::Data(data) => data,
            Received::Terminal(_) => Bytes::new(),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// N7LEM identifies itself with `password`: the session key, or
    /// what the answerer said instead.
    async fn identify(
        far: &mut Circuit,
        decoder: &mut Delimited<framing::DecodeError>,
        buf: &mut BytesMut,
        password: &str,
    ) -> Result<Key, handshake::Error> {
        let caller = Caller::new(&mut rand::rng(), &id("N7LEM"), password);
        send(far, caller.hello()).await;
        let (proof, caller) = caller.on_challenge(&next(far, decoder, buf).await)?;
        send(far, proof).await;
        caller.on_confirmation(&next(far, decoder, buf).await)
    }

    fn one_message() -> Vec<TxEntry> {
        vec![TxEntry {
            proposal: proposal::Message {
                format: Kind::Binary,
                msg_type: message::Type::Personal,
                from: "N7LEM".into(),
                to: "VK2DOT".into(),
                at_bbs: urf::types::message::At::new("VK2DOT"),
                bid: urf::types::message::Bid::new("1_N7LEM").unwrap(),
                size: 5,
            },
            msg_id: message::Id(1),
            body: b"hello".to_vec(),
            created: jiff::Timestamp::UNIX_EPOCH,
            subject: "Hi".into(),
        }]
    }

    /// Identify, send one message, and answer with what came back:
    /// the kind of the answer and the outbound steps it produced.
    async fn deliver_one(
        far: &mut Circuit,
        password: &str,
    ) -> Result<(frame::Kind, Vec<Step>), handshake::Error> {
        let mut decoder = framing::frames();
        let mut buf = BytesMut::new();
        let key = identify(far, &mut decoder, &mut buf, password).await?;
        let mut outbound = Outbound::new(&key, one_message());
        for step in outbound.start().unwrap() {
            if let Step::Send(frame) = step {
                send(far, frame).await;
            }
        }
        let answer = next(far, &mut decoder, &mut buf).await;
        let kind = Frame::decode(&answer, &key).unwrap().header.kind;
        Ok((kind, outbound.on_frame(&answer).unwrap()))
    }

    #[tokio::test]
    async fn an_abtp_caller_proves_its_password_and_its_message_is_stored() {
        let (mut far, session, stored) = vk2dot(Some("s3cret"), || Ok(message::Id(3))).await;

        let (kind, steps) = deliver_one(&mut far, "s3cret").await.unwrap();

        assert_eq!(kind, frame::Kind::Ack);
        assert_eq!(steps, vec![Step::MarkForwarded(message::Id(1)), Step::Done]);
        far.disconnect();
        session.await.unwrap();
        assert_eq!(
            stored.await.unwrap(),
            vec![(
                "N7LEM".to_owned(),
                "VK2DOT".to_owned(),
                "1_N7LEM".to_owned(),
                b"hello".to_vec()
            )]
        );
    }

    #[tokio::test]
    async fn a_wrong_password_is_refused_and_nothing_is_stored() {
        let (mut far, session, stored) = vk2dot(Some("s3cret"), || Ok(message::Id(3))).await;

        let err = deliver_one(&mut far, "wrong").await.unwrap_err();

        assert_eq!(err, handshake::Error::Refused("the caller's proof is wrong".into()));
        session.await.unwrap();
        assert_eq!(stored.await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn a_caller_with_no_password_here_is_refused() {
        let (mut far, session, stored) = vk2dot(None, || Ok(message::Id(3))).await;

        let err = deliver_one(&mut far, "s3cret").await.unwrap_err();

        assert_eq!(err, handshake::Error::Refused("N7LEM has no password here".into()));
        session.await.unwrap();
        assert_eq!(stored.await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn a_message_the_store_already_knows_is_acknowledged_too() {
        let (mut far, session, _stored) = vk2dot(Some("s3cret"), || {
            Err(Rejection::DuplicateBid(urf::types::message::Bid::new("1_N7LEM").unwrap()))
        })
        .await;

        let (kind, steps) = deliver_one(&mut far, "s3cret").await.unwrap();

        assert_eq!(kind, frame::Kind::Ack);
        assert_eq!(steps[0], Step::MarkForwarded(message::Id(1)));
        far.disconnect();
        session.await.unwrap();
    }

    #[tokio::test]
    async fn a_message_the_store_cannot_keep_is_refused_with_the_reason() {
        let (mut far, session, _stored) = vk2dot(Some("s3cret"), || {
            Err(Rejection::Store(urf::store::StoreError::Io(std::io::Error::other("disk full"))))
        })
        .await;

        let (kind, steps) = deliver_one(&mut far, "s3cret").await.unwrap();

        assert_eq!(kind, frame::Kind::Nak);
        assert_eq!(
            steps[0],
            Step::Refused { msg_id: message::Id(1), reason: "forward: IO error: disk full".into() }
        );
        far.disconnect();
        session.await.unwrap();
    }
}
