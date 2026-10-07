// SPDX-License-Identifier: ISC

use std::sync::Mutex;

use super::*;
use twaudio::backend::{AudioInput, loopback_pair};

#[derive(Debug, PartialEq, Eq)]
enum Ptt {
    Keyed,
    Unkeyed,
}

struct Radio(Arc<Mutex<Vec<Ptt>>>);

impl crate::ptt::Ptt for Radio {
    fn key(&mut self) -> anyhow::Result<()> {
        self.0.lock().unwrap().push(Ptt::Keyed);
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        self.0.lock().unwrap().push(Ptt::Unkeyed);
        Ok(())
    }
}

const FIRST: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0first";
const SECOND: &[u8] = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0second";

struct Sent {
    ptt: Vec<Ptt>,
    replies: Vec<TxResult>,
    audio: Vec<f32>,
}

fn transmit(requests: &[(&[u8], config::Framing)]) -> Sent {
    let (output, mut input) = loopback_pair(1 << 21);
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut responses = Vec::new();
    for &(payload, framing) in requests {
        let (reply, response) = tokio::sync::oneshot::channel();
        sender
            .send(TxRequest {
                payload: bytes::Bytes::copy_from_slice(payload),
                framing,
                modulation: Modulation::Afsk1200,
                reply,
            })
            .unwrap();
        responses.push(response);
    }
    drop(sender);
    let ptt = Arc::new(Mutex::new(Vec::new()));
    let mut transmitter = on_a_clear_channel(output);
    transmitter.ptt = Box::new(Radio(ptt.clone()));
    run_tx(
        Transmitting {
            channel_id: "burst-test".into(),
            modulations: vec![ModulationConfig::Afsk1200(vec![])],
            sample_rate: 48000,
            tx_delay: None,
            tx_tail: None,
        },
        transmitter,
        receiver,
    );
    let mut audio = vec![0.0; 1 << 21];
    let count = input.read(&mut audio);
    audio.truncate(count);
    Sent {
        ptt: Arc::try_unwrap(ptt).unwrap().into_inner().unwrap(),
        replies: responses
            .into_iter()
            .map(|mut response| response.try_recv().unwrap())
            .collect(),
        audio,
    }
}

fn afsk() -> TxEncoder {
    build_encoders(&[ModulationConfig::Afsk1200(vec![])], 48000.0)
        .remove(&Modulation::Afsk1200)
        .unwrap()
}

#[test]
fn frames_queued_together_go_out_in_one_keying() {
    let framing = config::Framing::Hdlc;
    let sent = transmit(&[(FIRST, framing), (SECOND, framing)]);
    assert_eq!(sent.ptt, vec![Ptt::Keyed, Ptt::Unkeyed]);
    assert_eq!(sent.replies, vec![TxResult::Accepted, TxResult::Accepted]);
    let bits = twmodem::framing::burst(
        &twmodem::framing::preamble(framing, twmodem::channel::Modulation::Afsk1200, None),
        &[
            twmodem::framing::frame(FIRST, framing).unwrap(),
            twmodem::framing::frame(SECOND, framing).unwrap(),
        ],
        &twmodem::framing::tail(framing, twmodem::channel::Modulation::Afsk1200, None),
    );
    assert_eq!(sent.audio, afsk().burst(&bits, framing));
}

#[test]
fn a_frame_in_another_framing_ends_the_keying_and_keeps_its_place() {
    let hdlc = config::Framing::Hdlc;
    let il2p = config::Framing::Il2p(twl2::il2p::TrailingCrc::Absent);
    let sent = transmit(&[(FIRST, hdlc), (SECOND, il2p), (FIRST, il2p), (SECOND, hdlc)]);
    assert_eq!(
        sent.ptt,
        vec![
            Ptt::Keyed,
            Ptt::Unkeyed,
            Ptt::Keyed,
            Ptt::Unkeyed,
            Ptt::Keyed,
            Ptt::Unkeyed
        ]
    );
    assert_eq!(sent.replies, vec![TxResult::Accepted; 4]);
    let keying = |frames: &[&[u8]], framing| {
        twmodem::framing::burst(
            &twmodem::framing::preamble(framing, twmodem::channel::Modulation::Afsk1200, None),
            &frames
                .iter()
                .map(|payload| twmodem::framing::frame(payload, framing).unwrap())
                .collect::<Vec<_>>(),
            &twmodem::framing::tail(framing, twmodem::channel::Modulation::Afsk1200, None),
        )
    };
    let mut encoder = afsk();
    let mut expected = encoder.burst(&keying(&[FIRST], hdlc), hdlc);
    expected.extend(encoder.burst(&keying(&[SECOND, FIRST], il2p), il2p));
    expected.extend(encoder.burst(&keying(&[SECOND], hdlc), hdlc));
    assert_eq!(sent.audio, expected);
}

#[test]
fn frames_past_the_transmission_limit_wait_for_the_next_keying() {
    let long = [0u8; 590];
    let sent = transmit(&[
        (&long, config::Framing::Hdlc),
        (&long, config::Framing::Hdlc),
    ]);
    assert_eq!(
        sent.ptt,
        vec![Ptt::Keyed, Ptt::Unkeyed, Ptt::Keyed, Ptt::Unkeyed]
    );
    assert_eq!(sent.replies, vec![TxResult::Accepted; 2]);
}

#[test]
fn a_frame_longer_than_the_transmission_limit_is_refused_unsent() {
    let sent = transmit(&[(&[0u8; 800], config::Framing::Hdlc)]);
    assert_eq!(sent.ptt, vec![]);
    assert_eq!(
        sent.replies,
        vec![TxResult::Error(
            "frame is longer than the 5s transmission limit".into()
        )]
    );
    assert_eq!(sent.audio, Vec::<f32>::new());
}
