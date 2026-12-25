// SPDX-License-Identifier: ISC

use std::sync::Arc;

use tokio::time::Duration;

use messagesd_client::forward::Gone;
use messagesd_client::forward::abtp::Frames;
use messagesd_client::forward::abtp::framed;
use messagesd_client::forward::session::Completion;
use messagesd_client::forward::session::Ledger;
use urf::circuit::Circuit;
use urf::station;
use urf::transport::Endpoint;
use urf_forward::abtp::Outbound;
use urf_forward::abtp::handshake;
use urf_forward::abtp::handshake::Caller;
use urf_forward::abtp::outbound::Step;
use urf_forward::session::TxEntry;
use urf_mail::abtp::Key;

use super::dial;
use super::disconnect;

pub(crate) const ANSWER_WAIT: Duration = Duration::from_secs(300);

pub(crate) const RETRANSMIT_WAIT: Duration = Duration::from_secs(60);

pub(crate) struct Call {
    pub(crate) remote: station::Id,
    pub(crate) endpoint: Endpoint,
    pub(crate) caller: Caller,
}

pub(crate) async fn run_abtp_session(
    packet: Arc<urf::packetd::Protocol>,
    fwd: messagesd_client::forward::Handle,
    call: Call,
) -> Result<(), messagesd_client::forward::Error> {
    let Call { remote, endpoint, caller } = call;
    let dst = endpoint.to_string();
    let Some((mut circuit, tx_queue, mut ledger)) = dial(&packet, &fwd, &remote, endpoint).await?
    else {
        return Ok(());
    };
    let completion = match session(&fwd, &remote, caller, tx_queue, &mut circuit, &mut ledger).await
    {
        Ok(()) => {
            log::info!("ABTP[{remote}]: session with {dst} complete");
            Completion::Complete
        }
        Err(e) => {
            log::warn!("ABTP[{remote}]: {e}");
            Completion::Incomplete
        }
    };
    disconnect(circuit, ledger, &fwd, &remote, completion).await;
    Ok(())
}

async fn session(
    fwd: &messagesd_client::forward::Handle,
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
    fwd: &messagesd_client::forward::Handle,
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
    let gone = match frames.next(l4, RETRANSMIT_WAIT).await {
        Ok(frame) => {
            *silent = Duration::ZERO;
            return Ok(outbound.on_frame(&frame)?);
        }
        Err(Gone::Silent(waited)) => {
            *silent += waited;
            if *silent < ANSWER_WAIT {
                return Ok(outbound.on_timeout()?);
            }
            Gone::Silent(ANSWER_WAIT)
        }
        Err(gone) => gone,
    };
    Err(Error::Unanswered { gone, unanswered: outbound.unanswered() })
}

async fn send(l4: &Circuit, frame: Vec<u8>) -> Result<(), Error> {
    Ok(l4.send(framed(&frame)).await?)
}

async fn perform(
    fwd: &messagesd_client::forward::Handle,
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
enum Error {
    #[error("the handshake failed: {0}")]
    Handshake(handshake::Error),
    #[error("the handshake failed: {0}")]
    NoHandshake(Gone),
    #[error("{gone} with {unanswered} message(s) unanswered")]
    Unanswered { gone: Gone, unanswered: usize },
    #[error(transparent)]
    Outbound(#[from] urf_forward::abtp::Error),
    #[error(transparent)]
    Transport(#[from] urf::circuit::Error),
    #[error(transparent)]
    Forward(#[from] messagesd_client::forward::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    use messagesd::test_util::Served;
    use urf::circuit::Received;
    use urf::circuit::pair;
    use urf_forward::abtp::Inbound;
    use urf_forward::abtp::handshake;
    use urf_forward::abtp::inbound;
    use urf_mail::message;
    use urf_mail::message::testing::{NOW, new_message};
    use userd_client::srp;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn n7lem_with(password: &str) -> Caller {
        Caller::new(&mut rand::rng(), &id("N7LEM"), password)
    }

    fn entry(n: u32, body: &[u8]) -> TxEntry {
        TxEntry {
            subject: "Hi".into(),
            ..urf_forward::test_util::tx_entry(n, &format!("{n}_N7LEM"), "VK2DOT", body)
        }
    }

    fn messagesd_holding(count: usize) -> Served {
        let served = messagesd::test_util::served();
        for _ in 0..count {
            let new = new_message(message::Type::Personal, "N7LEM", "VK2DOT", "Hi", NOW);
            let queued = served.stores.messages.create_message(new, "body").unwrap();
            let to = vec![id("VK2DOT")];
            served.stores.messages.enqueue_for_remotes(queued, to, NOW).unwrap();
        }
        served
    }

    fn unconfirmed(messagesd: &Served) -> Vec<message::Id> {
        messagesd.stores.messages.pending_for_remote(&id("VK2DOT")).unwrap()
    }

    async fn answer(far: &Circuit, frame: Vec<u8>) {
        far.send(framed(&frame)).await.unwrap();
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
                    inbound::Step::Store(delivery) => {
                        bodies.push(delivery.body.to_vec());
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
        let messagesd = messagesd_holding(2);
        let fwd = messagesd.client.forward(&[]);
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

        assert_eq!(partner.await.unwrap(), vec![b"first".to_vec(), b"second".to_vec()]);
        assert_eq!(unconfirmed(&messagesd), []);
    }

    #[tokio::test]
    async fn a_wrong_password_is_refused_before_any_mail_is_sent() {
        let (mut near, far) = pair(8);
        let partner = partner(far, "s3cret", Ok(()));
        let messagesd = messagesd_holding(1);
        let fwd = messagesd.client.forward(&[]);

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

        assert_eq!(err.to_string(), "the handshake failed: refused: the caller's proof is wrong");
        assert_eq!(partner.await.unwrap(), Vec::<Vec<u8>>::new());
        assert_eq!(unconfirmed(&messagesd), [message::Id(1)]);
    }

    #[tokio::test]
    async fn a_refused_message_is_not_confirmed() {
        let (mut near, far) = pair(8);
        let partner = partner(far, "s3cret", Err("no room".into()));
        let messagesd = messagesd_holding(1);
        let fwd = messagesd.client.forward(&[]);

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

        assert_eq!(partner.await.unwrap(), vec![b"first".to_vec()]);
        assert_eq!(unconfirmed(&messagesd), [message::Id(1)]);
    }

    #[tokio::test]
    async fn a_partner_that_hangs_up_during_the_handshake_ends_the_session() {
        let (mut near, mut far) = pair(8);
        let messagesd = messagesd_holding(1);
        let fwd = messagesd.client.forward(&[]);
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

        assert_eq!(err.to_string(), "the handshake failed: the partner hung up");
        hangup.await.unwrap();
        assert_eq!(unconfirmed(&messagesd), [message::Id(1)]);
    }

    #[tokio::test]
    async fn a_partner_that_hangs_up_mid_exchange_leaves_the_rest_unanswered() {
        let (mut near, mut far) = pair(8);
        let messagesd = messagesd_holding(1);
        let fwd = messagesd.client.forward(&[]);
        let reg = srp::register(&mut rand::rng(), b"N7LEM", b"s3cret");
        let hangup = tokio::spawn(async move {
            let mut frames = Frames::default();
            partner_handshake(&mut far, &mut frames, &reg).await.unwrap();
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

        assert_eq!(err.to_string(), "the partner hung up with 1 message(s) unanswered");
        hangup.await.unwrap();
        assert_eq!(unconfirmed(&messagesd), [message::Id(1)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_partner_is_given_up_on() {
        let (mut near, far) = pair(8);
        let messagesd = messagesd_holding(1);
        let fwd = messagesd.client.forward(&[]);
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
        let messagesd = messagesd_holding(1);
        let fwd = messagesd.client.forward(&[]);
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

        assert!(waited >= RETRANSMIT_WAIT && waited < ANSWER_WAIT, "waited {waited:?}");
        assert_eq!(partner.await.unwrap(), vec![b"first".to_vec()]);
        assert_eq!(unconfirmed(&messagesd), []);
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_silent_after_the_handshake_is_sent_the_message_again_then_given_up_on() {
        let (mut near, mut far) = pair(8);
        let messagesd = messagesd_holding(1);
        let fwd = messagesd.client.forward(&[]);
        let reg = srp::register(&mut rand::rng(), b"N7LEM", b"s3cret");
        let silent = tokio::spawn(async move {
            let mut frames = Frames::default();
            partner_handshake(&mut far, &mut frames, &reg).await.unwrap();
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

        assert_eq!(err.to_string(), "no answer in 300s with 1 message(s) unanswered");
        assert_eq!(waited, ANSWER_WAIT);
        let sends = (ANSWER_WAIT.as_secs() / RETRANSMIT_WAIT.as_secs()) as usize;
        assert_eq!(silent.await.unwrap(), 2 * sends);
        assert_eq!(unconfirmed(&messagesd), [message::Id(1)]);
    }

    #[tokio::test]
    async fn an_empty_queue_identifies_itself_and_ends() {
        let (mut near, far) = pair(8);
        let partner = partner(far, "s3cret", Ok(()));
        let messagesd = messagesd_holding(0);
        let fwd = messagesd.client.forward(&[]);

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
