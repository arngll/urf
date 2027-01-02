// SPDX-License-Identifier: ISC

use std::sync::Mutex;

use super::*;
use crate::service::tests::{accepted, on, service_with};
use futures::FutureExt;
use tokio_stream::StreamExt;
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

pub(super) const FIRST: &[u8] =
    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0first";
pub(super) const SECOND: &[u8] =
    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0second";

struct Sent {
    ptt: Vec<Ptt>,
    replies: Vec<TxResult>,
    audio: Vec<f32>,
}

struct Transmitted {
    ptt: Vec<Ptt>,
    audio: Vec<f32>,
}

pub(super) fn on_afsk(il2p_fec_level_bit: config::FecLevelBit) -> Transmitting {
    Transmitting {
        channel_id: "burst-test".into(),
        modulations: vec![ModulationConfig::Afsk1200(vec![])],
        stream: MONO,
        tx_delay: None,
        tx_tail: None,
        il2p_fec_level_bit,
    }
}

fn transmit(
    il2p_fec_level_bit: config::FecLevelBit,
    requests: &[(&[u8], config::Framing)],
) -> Sent {
    transmit_on(&on_afsk(il2p_fec_level_bit), Modulation::Afsk1200, requests)
}

fn transmit_on(
    channel: &Transmitting,
    modulation: Modulation,
    requests: &[(&[u8], config::Framing)],
) -> Sent {
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut responses = Vec::new();
    for &(payload, framing) in requests {
        let (reply, response) = tokio::sync::oneshot::channel();
        sender
            .send(TxRequest {
                payload: bytes::Bytes::copy_from_slice(payload),
                framing,
                modulation,
                skip_persistence: false,
                deadline: None,
                reply,
            })
            .unwrap();
        responses.push(response);
    }
    drop(sender);
    let Transmitted { ptt, audio } = transmit_queued(channel, &receiver);
    let replies = responses.into_iter().map(|mut response| response.try_recv().unwrap()).collect();
    Sent { ptt, replies, audio }
}

fn transmit_queued(
    channel: &Transmitting,
    requests: &std::sync::mpsc::Receiver<TxRequest>,
) -> Transmitted {
    let (output, mut input) = loopback_pair(1 << 21);
    let ptt = Arc::new(Mutex::new(Vec::new()));
    let mut transmitter = on_a_clear_channel(output);
    transmitter.ptt = Box::new(Radio(ptt.clone()));
    run_tx(channel, transmitter, requests);
    let mut audio = vec![0.0; 1 << 21];
    let count = input.read(&mut audio);
    audio.truncate(count);
    Transmitted { ptt: Arc::try_unwrap(ptt).unwrap().into_inner().unwrap(), audio }
}

pub(super) fn afsk() -> TxEncoder {
    build_encoders(&[ModulationConfig::Afsk1200(vec![])], MONO)
        .remove(&Modulation::Afsk1200)
        .unwrap()
}

fn first_and_second(framing: config::Framing) -> Vec<bool> {
    twmodem::framing::burst(
        &twmodem::framing::preamble(framing, twmodem::channel::Modulation::Afsk1200, None),
        &[
            twmodem::framing::frame(FIRST, framing, config::FecLevelBit::Clear).unwrap(),
            twmodem::framing::frame(SECOND, framing, config::FecLevelBit::Clear).unwrap(),
        ],
        &twmodem::framing::tail(framing, twmodem::channel::Modulation::Afsk1200, None),
    )
}

#[test]
fn frames_queued_together_go_out_in_one_keying() {
    let framing = config::Framing::Hdlc;
    let sent = transmit(config::FecLevelBit::Clear, &[(FIRST, framing), (SECOND, framing)]);
    assert_eq!(sent.ptt, vec![Ptt::Keyed, Ptt::Unkeyed]);
    assert_eq!(sent.replies, vec![TxResult::Accepted, TxResult::Accepted]);
    assert_eq!(sent.audio, afsk().burst(&first_and_second(framing), framing));
}

#[tokio::test]
async fn frames_a_client_sends_before_the_first_is_played_share_a_keying_and_are_each_answered() {
    let (sender, requests) = std::sync::mpsc::channel();
    let (service, _, _) = service_with(vec![], sender);
    let frames = [Ok(on("test-ch", FIRST)), Ok(on("test-ch", SECOND))];
    let mut answers = service.answers(tokio_stream::iter(frames));
    assert!(answers.next().now_or_never().is_none());

    let (sender, queued) = std::sync::mpsc::channel();
    requests.try_iter().for_each(|request| sender.send(request).unwrap());
    drop(sender);
    let framing = config::Framing::Hdlc;
    let sent = transmit_queued(&on_afsk(config::FecLevelBit::Clear), &queued);
    assert_eq!(sent.ptt, vec![Ptt::Keyed, Ptt::Unkeyed]);
    assert_eq!(sent.audio, afsk().burst(&first_and_second(framing), framing));
    let answers: Vec<_> = answers.map(Result::unwrap).collect().await;
    assert_eq!(answers, [accepted(), accepted()]);
}

#[test]
fn a_frame_in_another_framing_ends_the_keying_and_keeps_its_place() {
    let hdlc = config::Framing::Hdlc;
    let il2p = config::Framing::Il2p(twl2::il2p::TrailingCrc::Absent);
    let sent = transmit(
        config::FecLevelBit::Clear,
        &[(FIRST, hdlc), (SECOND, il2p), (FIRST, il2p), (SECOND, hdlc)],
    );
    assert_eq!(
        sent.ptt,
        vec![Ptt::Keyed, Ptt::Unkeyed, Ptt::Keyed, Ptt::Unkeyed, Ptt::Keyed, Ptt::Unkeyed]
    );
    assert_eq!(sent.replies, vec![TxResult::Accepted; 4]);
    let keying = |frames: &[&[u8]], framing| {
        twmodem::framing::burst(
            &twmodem::framing::preamble(framing, twmodem::channel::Modulation::Afsk1200, None),
            &frames
                .iter()
                .map(|payload| {
                    twmodem::framing::frame(payload, framing, config::FecLevelBit::Clear).unwrap()
                })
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
    let sent = transmit(
        config::FecLevelBit::Clear,
        &[(&long, config::Framing::Hdlc), (&long, config::Framing::Hdlc)],
    );
    assert_eq!(sent.ptt, vec![Ptt::Keyed, Ptt::Unkeyed, Ptt::Keyed, Ptt::Unkeyed]);
    assert_eq!(sent.replies, vec![TxResult::Accepted; 2]);
}

#[test]
fn a_frame_longer_than_the_transmission_limit_is_refused_unsent() {
    let sent = transmit(config::FecLevelBit::Clear, &[(&[0u8; 800], config::Framing::Hdlc)]);
    assert_eq!(sent.ptt, vec![]);
    assert_eq!(
        sent.replies,
        vec![TxResult::Error(
            "frame takes longer to send than the 4.5s that a transmission may carry".into()
        )]
    );
    assert_eq!(sent.audio, Vec::<f32>::new());
}

fn full_packet(digipeaters: usize) -> Vec<u8> {
    let digipeated = b"\x9c\x60\x86\x82\x98\x98\x60".repeat(digipeaters);
    [&FIRST[..7], &digipeated, &FIRST[7..16], &[b'x'; 255]].concat()
}

fn is_sent_as_hdlc_when_queued_as_fx25(packet: &[u8]) {
    let sent = transmit(config::FecLevelBit::Clear, &[(packet, config::Framing::Fx25)]);
    assert_eq!(sent.replies, vec![TxResult::Accepted]);
    let hdlc = config::Framing::Hdlc;
    let bits = twmodem::framing::burst(
        &twmodem::framing::preamble(hdlc, twmodem::channel::Modulation::Afsk1200, None),
        &[twmodem::framing::frame(packet, hdlc, config::FecLevelBit::Clear).unwrap()],
        &twmodem::framing::tail(hdlc, twmodem::channel::Modulation::Afsk1200, None),
    );
    assert_eq!(sent.audio, afsk().burst(&bits, hdlc));
}

#[test]
fn a_full_packet_queued_as_fx25_is_sent_as_hdlc() {
    is_sent_as_hdlc_when_queued_as_fx25(&full_packet(0));
}

#[test]
fn a_full_packet_through_eight_digipeaters_queued_as_fx25_is_sent_as_hdlc() {
    is_sent_as_hdlc_when_queued_as_fx25(&full_packet(8));
}

#[test]
fn two_full_packets_queued_as_fx25_share_a_keying_and_a_third_waits_for_the_next() {
    let packet = full_packet(0);
    let sent =
        transmit(config::FecLevelBit::Clear, &[(packet.as_slice(), config::Framing::Fx25); 3]);
    assert_eq!(sent.ptt, vec![Ptt::Keyed, Ptt::Unkeyed, Ptt::Keyed, Ptt::Unkeyed]);
    assert_eq!(sent.replies, vec![TxResult::Accepted; 3]);
}

#[test]
fn a_full_packet_fits_in_a_transmission_with_the_longest_tx_delay_and_tx_tail() {
    let channel = Transmitting {
        channel_id: "burst-test".into(),
        modulations: vec![ModulationConfig::Afsk1200(vec![])],
        stream: MONO,
        tx_delay: Some(config::LONGEST_TX_DELAY),
        tx_tail: Some(config::LONGEST_TX_TAIL),
        il2p_fec_level_bit: config::FecLevelBit::Clear,
    };
    let most_stuffed = [&FIRST[..16], &[0xff; 255][..]].concat();
    for packet in [most_stuffed, full_packet(8)] {
        let sent = transmit_on(&channel, Modulation::Afsk1200, &[(&packet, config::Framing::Hdlc)]);
        assert_eq!(sent.replies, vec![TxResult::Accepted]);
    }
}

const UI: &[u8] = b"\x86\xa2\x40\x40\x40\x40\x60\x96\x96\x68\x90\x8a\x94\xff\x03\xf0";

fn sends_ui_as(il2p_fec_level_bit: config::FecLevelBit, frame: &[u8]) {
    let il2pc = config::Framing::Il2p(config::TrailingCrc::Present);
    let sent = transmit(il2p_fec_level_bit, &[(UI, il2pc)]);
    assert_eq!(sent.replies, vec![TxResult::Accepted]);
    let bits = twmodem::framing::burst(
        &twmodem::framing::preamble(il2pc, twmodem::channel::Modulation::Afsk1200, None),
        &[twl2::bits::msb_first(frame).collect()],
        &twmodem::framing::tail(il2pc, twmodem::channel::Modulation::Afsk1200, None),
    );
    assert_eq!(sent.audio, afsk().burst(&bits, il2pc));
}

#[test]
fn a_channel_sends_il2p_with_the_fec_level_bit_clear() {
    sends_ui_as(
        config::FecLevelBit::Clear,
        b"\xf1\x5e\x48\x6a\xea\x9c\xc2\x01\x11\xfc\x14\x1f\xda\x6e\xf2\x53\x91\xbd\x47\x6c\x54\x54",
    );
}

#[test]
fn a_channel_configured_to_set_the_fec_level_bit_sends_il2p_with_it_set() {
    sends_ui_as(
        config::FecLevelBit::Set,
        b"\xf1\x5e\x48\xe2\x22\x76\x1a\xe3\x45\x90\xed\xfd\x06\xca\xe1\x69\x84\x4a\x47\x6c\x54\x54",
    );
}

fn direct_qpsk(symbol_rate: f32, fec: twmodem::psk::coding::Code) -> ModulationConfig {
    ModulationConfig::Qpsk(config::PskConfig {
        symbol_rate,
        rrc_alpha: 0.25,
        fec,
        baseband: twaudio::iq_adapter::IqMode::Direct,
    })
}

fn is_sent_with_the_first_of(first: ModulationConfig, second: ModulationConfig) {
    let hdlc = config::Framing::Hdlc;
    let stream = stream_for(&first);
    let bits = twmodem::framing::burst(
        &twmodem::framing::preamble(hdlc, first.modem(), None),
        &[twmodem::framing::frame(FIRST, hdlc, config::FecLevelBit::Clear).unwrap()],
        &twmodem::framing::tail(hdlc, first.modem(), None),
    );
    let expected = build_encoders(std::slice::from_ref(&first), stream)
        .remove(&Modulation::Qpsk)
        .unwrap()
        .burst(&bits, hdlc);

    let channel = Transmitting {
        channel_id: "burst-test".into(),
        modulations: vec![first, second],
        stream,
        tx_delay: None,
        tx_tail: None,
        il2p_fec_level_bit: config::FecLevelBit::Clear,
    };
    let sent = transmit_on(&channel, Modulation::Qpsk, &[(FIRST, hdlc)]);
    assert_eq!(sent.replies, vec![TxResult::Accepted]);
    assert_eq!(sent.audio, expected);
}

#[test]
fn a_modulation_listed_twice_is_sent_at_the_symbol_rate_of_its_first_entry() {
    let uncoded = twmodem::psk::coding::Code::None;
    is_sent_with_the_first_of(direct_qpsk(16000.0, uncoded), direct_qpsk(1600.0, uncoded));
}

#[test]
fn a_modulation_listed_twice_is_sent_with_the_fec_of_its_first_entry() {
    let ldpc = twmodem::psk::coding::Code::LdpcTc512;
    let uncoded = twmodem::psk::coding::Code::None;
    is_sent_with_the_first_of(direct_qpsk(16000.0, ldpc), direct_qpsk(16000.0, uncoded));
}
