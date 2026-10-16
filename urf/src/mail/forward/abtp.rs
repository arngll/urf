// SPDX-License-Identifier: ISC

use std::sync::Arc;

use bytes::{Bytes, BytesMut};
use tokio::time::Duration;
use tokio_util::codec::Decoder;

use crate::circuit::Circuit;
use crate::circuit::Delimited;
use crate::circuit::Received;
use crate::mail::abtp::Inbound;
use crate::mail::abtp::Outbound;
use crate::mail::abtp::inbound;
use crate::mail::abtp::outbound::Step;
use crate::mail::forward::Rejection;
use crate::mail::forward::session::{Ledger, Link};
use crate::mail::protocol::abtp::framing;
use crate::mail::protocol::abtp::handshake;
use crate::mail::protocol::abtp::handshake::Caller;
use crate::mail::session::TxEntry;
use crate::transport::Endpoint;
use crate::types::abtp::Key;
use crate::types::station;

pub const ANSWER_WAIT: Duration = Duration::from_secs(300);

pub const RETRANSMIT_WAIT: Duration = Duration::from_secs(60);

pub struct Call {
    pub remote: station::Id,
    pub endpoint: Endpoint,
    pub caller: Caller,
    pub tx_queue: Vec<TxEntry>,
}

pub async fn run_abtp_session(
    packet: Arc<crate::packet::Protocol>,
    fwd: crate::mail::forward::Handle,
    call: Call,
) {
    let Call { remote, endpoint, caller, tx_queue } = call;
    let dst = endpoint.to_string();
    let mut ledger = Ledger::open(&tx_queue);
    log::info!("ABTP[{remote}]: connecting to {dst} ({} messages queued)", tx_queue.len());
    let mut circuit = match packet.connect(endpoint).await {
        Ok(established) => established.circuit,
        Err(e) => {
            log::warn!("ABTP[{remote}]: connect to {dst} failed: {e}");
            ledger.close(&fwd, &remote, false).await;
            return;
        }
    };
    let complete = match session(&fwd, &remote, caller, tx_queue, &mut circuit, &mut ledger).await {
        Ok(()) => {
            log::info!("ABTP[{remote}]: session with {dst} complete");
            true
        }
        Err(e) => {
            log::warn!("ABTP[{remote}]: {e}");
            false
        }
    };
    circuit.disconnect();
    ledger.close(&fwd, &remote, complete).await;
}

async fn session(
    fwd: &crate::mail::forward::Handle,
    remote: &station::Id,
    caller: Caller,
    tx_queue: Vec<TxEntry>,
    l4: &mut Circuit,
    ledger: &mut Ledger,
) -> Result<(), Error> {
    let mut frames = Frames::default();
    let key = identify(caller, &mut frames, l4).await?;
    exchange(fwd, remote, Outbound::new(&key, tx_queue), &mut frames, l4, ledger).await
}

async fn identify(caller: Caller, frames: &mut Frames, l4: &mut Circuit) -> Result<Key, Error> {
    send(l4, caller.hello()).await?;
    let challenge = frames.next(l4, ANSWER_WAIT).await.map_err(Error::NoHandshake)?;
    let (proof, caller) = caller.on_challenge(&challenge).map_err(Error::Handshake)?;
    send(l4, proof).await?;
    let confirmation = frames.next(l4, ANSWER_WAIT).await.map_err(Error::NoHandshake)?;
    caller.on_confirmation(&confirmation).map_err(Error::Handshake)
}

async fn exchange(
    fwd: &crate::mail::forward::Handle,
    remote: &station::Id,
    mut outbound: Outbound,
    frames: &mut Frames,
    l4: &mut Circuit,
    ledger: &mut Ledger,
) -> Result<(), Error> {
    let mut steps = outbound.start()?;
    let mut silent = Duration::ZERO;
    while !perform(fwd, remote, l4, steps, ledger).await? {
        steps = heard(&mut outbound, frames, l4, &mut silent).await?;
    }
    Ok(())
}

async fn heard(
    outbound: &mut Outbound,
    frames: &mut Frames,
    l4: &mut Circuit,
    silent: &mut Duration,
) -> Result<Vec<Step>, Error> {
    match frames.next(l4, RETRANSMIT_WAIT).await {
        Ok(frame) => {
            *silent = Duration::ZERO;
            Ok(outbound.on_frame(&frame)?)
        }
        Err(Gone::Silent(waited)) => {
            *silent += waited;
            if *silent >= ANSWER_WAIT {
                return Err(Error::Gone(Gone::Silent(ANSWER_WAIT)));
            }
            Ok(outbound.on_timeout()?)
        }
        Err(gone) => Err(Error::Unanswered { gone, unanswered: outbound.unanswered() }),
    }
}

async fn send(l4: &Circuit, frame: Vec<u8>) -> Result<(), Error> {
    Ok(l4.send(Bytes::from(framing::encode(&frame))).await?)
}

async fn perform(
    fwd: &crate::mail::forward::Handle,
    remote: &station::Id,
    l4: &Circuit,
    steps: Vec<Step>,
    ledger: &mut Ledger,
) -> Result<bool, Error> {
    for step in steps {
        match step {
            Step::Send(frame) => send(l4, frame).await?,
            Step::MarkForwarded(msg_id) => {
                log::info!("ABTP[{remote}]: message #{msg_id} acknowledged");
                ledger.taken(msg_id);
                fwd.confirm_sent(msg_id, *remote).await?;
            }
            Step::Refused { msg_id, reason } => {
                log::warn!("ABTP[{remote}]: message #{msg_id} refused: {reason}");
            }
            Step::Done => return Ok(true),
        }
    }
    Ok(false)
}

#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error("the caller's {0} did not come: {1}")]
    Missing(&'static str, Gone),
    #[error(transparent)]
    Handshake(#[from] handshake::Error),
    #[error("the hello names {named}, the caller is {caller}")]
    WrongCaller { named: station::Id, caller: station::Id },
    #[error(transparent)]
    Identity(#[from] crate::identity::Error),
    #[error("{0} has no password here")]
    NoPassword(station::Id),
    #[error(transparent)]
    Link(#[from] crate::circuit::Error),
}

pub struct Answering<'a> {
    pub forward: &'a crate::mail::forward::Handle,
    pub identity: &'a crate::identity::Local,
    pub remote: station::Id,
    pub idle: Duration,
}

pub async fn answer(answering: &Answering<'_>, link: &mut impl Link) {
    let remote = answering.remote;
    let mut frames = Frames::default();
    let key = match identify_caller(answering, link, &mut frames).await {
        Ok(key) => key,
        Err(reason) => {
            log::warn!("ABTP {remote}: {reason}");
            let _ = link.send(framed(&handshake::refusal(&reason.to_string()))).await;
            return;
        }
    };
    log::info!("ABTP {remote}: authenticated");
    let mut inbound = Inbound::new(&key);
    loop {
        let frame = match frames.next(link, answering.idle).await {
            Ok(frame) => frame,
            Err(Gone::HungUp) => return,
            Err(gone) => {
                log::warn!("ABTP {remote}: {gone}");
                return;
            }
        };
        let steps = match inbound.on_frame(&frame) {
            Ok(steps) => steps,
            Err(e) => {
                log::warn!("ABTP {remote}: {e}");
                return;
            }
        };
        for step in steps {
            let out = match step {
                inbound::Step::Send(frame) => vec![frame],
                inbound::Step::Store { envelope, body } => {
                    let outcome = store(answering, &envelope, body).await;
                    match inbound.stored(outcome) {
                        Ok(frames) => frames,
                        Err(e) => {
                            log::warn!("ABTP {remote}: {e}");
                            return;
                        }
                    }
                }
            };
            for frame in out {
                if link.send(framed(&frame)).await.is_err() {
                    return;
                }
            }
        }
    }
}

async fn identify_caller(
    answering: &Answering<'_>,
    link: &mut impl Link,
    frames: &mut Frames,
) -> Result<Key, Refusal> {
    let remote = &answering.remote;
    let frame =
        frames.next(link, answering.idle).await.map_err(|gone| Refusal::Missing("hello", gone))?;
    let hello = handshake::hello(&frame)?;
    if hello.id() != remote {
        return Err(Refusal::WrongCaller { named: *hello.id(), caller: *remote });
    }
    let challenge = answering
        .identity
        .srp_challenge(remote.operator())?
        .ok_or_else(|| Refusal::NoPassword(*remote))?;
    let frame = hello.challenge(&challenge.salt, &challenge.b_pub);
    link.send(framed(&frame)).await?;
    let frame =
        frames.next(link, answering.idle).await.map_err(|gone| Refusal::Missing("proof", gone))?;
    let (a_pub, m1) = handshake::proof(&frame)?;
    let proven = answering
        .identity
        .srp_prove(challenge.token, &a_pub, &m1)
        .ok_or(handshake::Error::BadProof)?;
    let confirmation = handshake::confirmation(&proven.server_proof);
    link.send(framed(&confirmation)).await?;
    Ok(handshake::key(&proven.session_key)?)
}

async fn store(
    answering: &Answering<'_>,
    envelope: &crate::mail::abtp::Envelope,
    body: Vec<u8>,
) -> Result<(), crate::mail::forward::Error> {
    let remote = answering.remote;
    let bid = envelope.bid.as_ref().map_or_else(String::new, ToString::to_string);
    match answering.forward.receive_message(envelope.delivery(body.into())).await {
        Ok(msg_id) => {
            log::info!(
                "ABTP {remote}: stored message #{msg_id} from {} to {} (bid={bid})",
                envelope.from,
                envelope.to
            );
            Ok(())
        }
        Err(crate::mail::forward::Error::Rejected(Rejection::DuplicateBid(_))) => {
            log::info!("ABTP {remote}: already have bid={bid}");
            Ok(())
        }
        Err(e) => {
            log::warn!("ABTP {remote}: store rejected bid={bid}: {e}");
            Err(e)
        }
    }
}

fn framed(frame: &[u8]) -> Bytes {
    Bytes::from(framing::encode(frame))
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("the handshake failed: {0}")]
    Handshake(handshake::Error),
    #[error("the handshake failed: {0}")]
    NoHandshake(Gone),
    #[error("{gone} with {unanswered} message(s) unanswered")]
    Unanswered { gone: Gone, unanswered: usize },
    #[error(transparent)]
    Gone(Gone),
    #[error(transparent)]
    Outbound(#[from] crate::mail::abtp::Error),
    #[error(transparent)]
    Transport(#[from] crate::circuit::Error),
    #[error(transparent)]
    Forward(#[from] crate::mail::forward::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Gone {
    #[error("no answer in {}s", .0.as_secs())]
    Silent(Duration),
    #[error("link reset {0}")]
    Reset(String),
    #[error("data lost ({0})")]
    Lost(String),
    #[error("the partner hung up")]
    HungUp,
    #[error("{0}")]
    Malformed(String),
}

pub struct Frames {
    decoder: Delimited<framing::DecodeError>,
    buf: BytesMut,
}

impl Default for Frames {
    fn default() -> Self {
        Self { decoder: framing::frames(), buf: BytesMut::new() }
    }
}

impl Frames {
    pub async fn next(&mut self, link: &mut impl Link, wait: Duration) -> Result<Vec<u8>, Gone> {
        loop {
            if let Some(frame) =
                self.decoder.decode(&mut self.buf).map_err(|e| Gone::Malformed(e.to_string()))?
            {
                return Ok(frame);
            }
            let received =
                tokio::time::timeout(wait, link.recv()).await.map_err(|_| Gone::Silent(wait))?;
            self.take(received)?;
        }
    }

    fn take(&mut self, received: Result<Received, crate::circuit::Error>) -> Result<(), Gone> {
        match received {
            Ok(Received::Data(data)) => self.buf.extend_from_slice(&data),
            Ok(Received::Reset(reset)) => return Err(Gone::Reset(reset.to_string())),
            Ok(Received::Lost(loss)) => return Err(Gone::Lost(loss.to_string())),
            Ok(Received::Terminal(_)) => {}
            Ok(Received::Closed(_)) | Err(_) => return Err(Gone::HungUp),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    use crate::circuit::pair;
    use crate::mail::abtp::Inbound;
    use crate::mail::abtp::inbound;
    use crate::mail::fbb::proposal;
    use crate::mail::fbb::proposal::Kind;
    use crate::mail::protocol::abtp::handshake;
    use crate::types::crypto::srp;
    use crate::types::message;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn n7lem_with(password: &str) -> Caller {
        Caller::new(&mut rand::rng(), &id("N7LEM"), password)
    }

    fn entry(n: u32, body: &[u8]) -> TxEntry {
        TxEntry {
            proposal: proposal::Message {
                format: Kind::Binary,
                msg_type: message::Type::Personal,
                from: "N7LEM".into(),
                to: "VK2DOT".into(),
                at_bbs: crate::types::message::At::new("VK2DOT"),
                bid: crate::types::message::Bid::new(&format!("{n}_N7LEM")).unwrap(),
                size: body.len(),
            },
            msg_id: message::Id(n),
            body: body.to_vec(),
            created: jiff::Timestamp::UNIX_EPOCH,
            subject: "Hi".into(),
        }
    }

    fn recording_forward()
    -> (crate::mail::forward::Handle, tokio::task::JoinHandle<Vec<(message::Id, String)>>) {
        let (tx, mut rx) = mpsc::channel(4);
        let confirmed = tokio::spawn(async move {
            let mut got = Vec::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    crate::mail::forward::Command::ConfirmSent { msg_id, remote } => {
                        got.push((msg_id, remote.to_string()));
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            got
        });
        (crate::mail::forward::Handle::new(tx), confirmed)
    }

    async fn answer(far: &Circuit, frame: Vec<u8>) {
        far.send(Bytes::from(framing::encode(&frame))).await.unwrap();
    }

    fn partner(
        far: Circuit,
        password: &str,
        outcome: Result<(), String>,
    ) -> tokio::task::JoinHandle<Vec<Vec<u8>>> {
        partner_losing(far, password, outcome, None)
    }

    fn partner_losing(
        mut far: Circuit,
        password: &str,
        outcome: Result<(), String>,
        lose: Option<usize>,
    ) -> tokio::task::JoinHandle<Vec<Vec<u8>>> {
        let reg = srp::register(&mut rand::rng(), b"N7LEM", password.as_bytes());
        tokio::spawn(async move {
            let mut frames = Frames::default();
            let Some(key) = partner_handshake(&mut far, &mut frames, &reg).await else {
                return Vec::new();
            };
            partner_session(&mut far, &mut frames, &key, &outcome, lose).await
        })
    }

    async fn partner_handshake(
        far: &mut Circuit,
        frames: &mut Frames,
        reg: &srp::Registration,
    ) -> Option<Key> {
        let hello = handshake::hello(&frames.next(far, ANSWER_WAIT).await.unwrap()).unwrap();
        let session = srp::ServerSession::new(&mut rand::rng(), &reg.verifier);
        let challenge = hello.challenge(&reg.salt, session.public_ephemeral());
        answer(far, challenge).await;
        let proof = frames.next(far, ANSWER_WAIT).await.unwrap();
        let verified = handshake::proof(&proof).and_then(|(a_pub, m1)| {
            session.verify(&a_pub, &m1).map_err(|_| handshake::Error::BadProof)
        });
        let (confirmation, key) = match verified {
            Ok(verified) => (
                handshake::confirmation(&verified.server_proof),
                handshake::key(&verified.session_key).unwrap(),
            ),
            Err(e) => {
                answer(far, handshake::refusal(&e.to_string())).await;
                return None;
            }
        };
        answer(far, confirmation).await;
        Some(key)
    }

    async fn partner_session(
        far: &mut Circuit,
        frames: &mut Frames,
        key: &Key,
        outcome: &Result<(), String>,
        lose: Option<usize>,
    ) -> Vec<Vec<u8>> {
        let mut inbound = Inbound::new(key);
        let mut bodies = Vec::new();
        let mut heard = 0;
        loop {
            let frame = match frames.next(far, ANSWER_WAIT).await {
                Ok(frame) => frame,
                Err(Gone::HungUp) => return bodies,
                Err(other) => panic!("unexpected {other:?}"),
            };
            heard += 1;
            if lose == Some(heard - 1) {
                continue;
            }
            for step in inbound.on_frame(&frame).unwrap() {
                let out = match step {
                    inbound::Step::Send(frame) => vec![frame],
                    inbound::Step::Store { body, .. } => {
                        bodies.push(body);
                        inbound.stored(outcome.clone()).unwrap()
                    }
                };
                for frame in out {
                    answer(far, frame).await;
                }
            }
        }
    }

    #[tokio::test]
    async fn every_acknowledged_message_is_confirmed_and_the_session_ends() {
        let (mut near, far) = pair(8);
        let partner = partner(far, "s3cret", Ok(()));
        let (fwd, confirmed) = recording_forward();
        let queue = vec![entry(1, b"first"), entry(2, b"second")];

        session(
            &fwd,
            &id("VK2DOT"),
            n7lem_with("s3cret"),
            queue,
            &mut near,
            &mut Ledger::open(&[]),
        )
        .await
        .unwrap();
        near.disconnect();
        drop(fwd);

        assert_eq!(partner.await.unwrap(), vec![b"first".to_vec(), b"second".to_vec()]);
        assert_eq!(
            confirmed.await.unwrap(),
            vec![(message::Id(1), "VK2DOT".to_owned()), (message::Id(2), "VK2DOT".to_owned())]
        );
    }

    #[tokio::test]
    async fn a_wrong_password_is_refused_before_any_mail_is_sent() {
        let (mut near, far) = pair(8);
        let partner = partner(far, "s3cret", Ok(()));
        let (fwd, confirmed) = recording_forward();

        let err = session(
            &fwd,
            &id("VK2DOT"),
            n7lem_with("wrong"),
            vec![entry(1, b"first")],
            &mut near,
            &mut Ledger::open(&[]),
        )
        .await
        .unwrap_err();
        near.disconnect();
        drop(fwd);

        assert_eq!(err.to_string(), "the handshake failed: refused: the caller's proof is wrong");
        assert_eq!(partner.await.unwrap(), Vec::<Vec<u8>>::new());
        assert_eq!(confirmed.await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn a_refused_message_is_not_confirmed() {
        let (mut near, far) = pair(8);
        let partner = partner(far, "s3cret", Err("no room".into()));
        let (fwd, confirmed) = recording_forward();

        session(
            &fwd,
            &id("VK2DOT"),
            n7lem_with("s3cret"),
            vec![entry(1, b"first")],
            &mut near,
            &mut Ledger::open(&[]),
        )
        .await
        .unwrap();
        near.disconnect();
        drop(fwd);

        assert_eq!(partner.await.unwrap(), vec![b"first".to_vec()]);
        assert_eq!(confirmed.await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn a_partner_that_hangs_up_during_the_handshake_ends_the_session() {
        let (mut near, mut far) = pair(8);
        let (fwd, confirmed) = recording_forward();
        let hangup = tokio::spawn(async move {
            let Ok(Received::Data(_)) = far.recv().await else { panic!() };
            far.disconnect();
        });

        let err = session(
            &fwd,
            &id("VK2DOT"),
            n7lem_with("s3cret"),
            vec![entry(1, b"first")],
            &mut near,
            &mut Ledger::open(&[]),
        )
        .await
        .unwrap_err();
        drop(fwd);

        assert_eq!(err.to_string(), "the handshake failed: the partner hung up");
        hangup.await.unwrap();
        assert_eq!(confirmed.await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn a_partner_that_hangs_up_mid_exchange_leaves_the_rest_unanswered() {
        let (mut near, mut far) = pair(8);
        let (fwd, confirmed) = recording_forward();
        let reg = srp::register(&mut rand::rng(), b"N7LEM", b"s3cret");
        let hangup = tokio::spawn(async move {
            let mut frames = Frames::default();
            let hello =
                handshake::hello(&frames.next(&mut far, ANSWER_WAIT).await.unwrap()).unwrap();
            let session = srp::ServerSession::new(&mut rand::rng(), &reg.verifier);
            let challenge = hello.challenge(&reg.salt, session.public_ephemeral());
            answer(&far, challenge).await;
            let (a_pub, m1) =
                handshake::proof(&frames.next(&mut far, ANSWER_WAIT).await.unwrap()).unwrap();
            let verified = session.verify(&a_pub, &m1).unwrap();
            let confirmation = handshake::confirmation(&verified.server_proof);
            answer(&far, confirmation).await;
            let Ok(Received::Data(_)) = far.recv().await else { panic!() };
            far.disconnect();
        });

        let err = session(
            &fwd,
            &id("VK2DOT"),
            n7lem_with("s3cret"),
            vec![entry(1, b"first")],
            &mut near,
            &mut Ledger::open(&[]),
        )
        .await
        .unwrap_err();
        drop(fwd);

        assert_eq!(err.to_string(), "the partner hung up with 1 message(s) unanswered");
        hangup.await.unwrap();
        assert_eq!(confirmed.await.unwrap(), vec![]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_partner_is_given_up_on() {
        let (mut near, far) = pair(8);
        let (fwd, _confirmed) = recording_forward();
        let t0 = tokio::time::Instant::now();

        let err = session(
            &fwd,
            &id("VK2DOT"),
            n7lem_with("s3cret"),
            vec![entry(1, b"first")],
            &mut near,
            &mut Ledger::open(&[]),
        )
        .await
        .unwrap_err();

        assert_eq!(err.to_string(), "the handshake failed: no answer in 300s");
        assert_eq!(t0.elapsed(), ANSWER_WAIT);
        drop(far);
    }

    #[tokio::test(start_paused = true)]
    async fn a_frame_the_partner_never_heard_is_sent_again_after_the_retransmit_wait() {
        let (mut near, far) = pair(8);
        let partner = partner_losing(far, "s3cret", Ok(()), Some(1));
        let (fwd, confirmed) = recording_forward();
        let t0 = tokio::time::Instant::now();

        session(
            &fwd,
            &id("VK2DOT"),
            n7lem_with("s3cret"),
            vec![entry(1, b"first")],
            &mut near,
            &mut Ledger::open(&[]),
        )
        .await
        .unwrap();
        let waited = t0.elapsed();
        near.disconnect();
        drop(fwd);

        assert!(waited >= RETRANSMIT_WAIT && waited < ANSWER_WAIT, "waited {waited:?}");
        assert_eq!(partner.await.unwrap(), vec![b"first".to_vec()]);
        assert_eq!(confirmed.await.unwrap(), vec![(message::Id(1), "VK2DOT".to_owned())]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_silent_after_the_handshake_is_sent_the_message_again_then_given_up_on() {
        let (mut near, mut far) = pair(8);
        let (fwd, confirmed) = recording_forward();
        let reg = srp::register(&mut rand::rng(), b"N7LEM", b"s3cret");
        let silent = tokio::spawn(async move {
            let mut frames = Frames::default();
            let hello =
                handshake::hello(&frames.next(&mut far, ANSWER_WAIT).await.unwrap()).unwrap();
            let session = srp::ServerSession::new(&mut rand::rng(), &reg.verifier);
            answer(&far, hello.challenge(&reg.salt, session.public_ephemeral())).await;
            let (a_pub, m1) =
                handshake::proof(&frames.next(&mut far, ANSWER_WAIT).await.unwrap()).unwrap();
            let verified = session.verify(&a_pub, &m1).unwrap();
            answer(&far, handshake::confirmation(&verified.server_proof)).await;
            let mut heard = 0;
            while frames.next(&mut far, ANSWER_WAIT * 2).await.is_ok() {
                heard += 1;
            }
            heard
        });
        let t0 = tokio::time::Instant::now();

        let err = session(
            &fwd,
            &id("VK2DOT"),
            n7lem_with("s3cret"),
            vec![entry(1, b"first")],
            &mut near,
            &mut Ledger::open(&[]),
        )
        .await
        .unwrap_err();
        let waited = t0.elapsed();
        near.disconnect();
        drop(fwd);

        assert_eq!(err.to_string(), "no answer in 300s");
        assert_eq!(waited, ANSWER_WAIT);
        let sends = (ANSWER_WAIT.as_secs() / RETRANSMIT_WAIT.as_secs()) as usize;
        assert_eq!(silent.await.unwrap(), 2 * sends);
        assert_eq!(confirmed.await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn an_empty_queue_identifies_itself_and_ends() {
        let (mut near, far) = pair(8);
        let partner = partner(far, "s3cret", Ok(()));
        let (fwd, _confirmed) = recording_forward();

        session(
            &fwd,
            &id("VK2DOT"),
            n7lem_with("s3cret"),
            vec![],
            &mut near,
            &mut Ledger::open(&[]),
        )
        .await
        .unwrap();
        near.disconnect();

        assert_eq!(partner.await.unwrap(), Vec::<Vec<u8>>::new());
    }
}
