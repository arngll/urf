// SPDX-License-Identifier: ISC

use super::*;
use twaudio::backend::{AudioInput, loopback_pair};

const PAYLOAD: &[u8] =
    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0legacy wire regression";

fn transmit(
    modulation: ModulationConfig,
    framing: config::Framing,
    payload: &'static [u8],
) -> Vec<f32> {
    let (output, mut input) = loopback_pair(131072);
    let (requests, receiver) = std::sync::mpsc::channel();
    let (reply, mut response) = tokio::sync::oneshot::channel();
    requests
        .send(TxRequest {
            payload: bytes::Bytes::from_static(payload),
            framing,
            modulation: modulation.modulation_type(),
            skip_persistence: false,
            deadline: None,
            reply,
        })
        .unwrap();
    drop(requests);
    run_tx(
        &Transmitting {
            channel_id: "legacy-test".into(),
            stream: stream_for(&modulation),
            modulations: vec![modulation],
            tx_delay: None,
            tx_tail: None,
            il2p_fec_level_bit: config::FecLevelBit::Clear,
        },
        on_a_clear_channel(output),
        &receiver,
    );
    assert!(matches!(response.try_recv().unwrap(), TxResult::Accepted));
    let mut samples = vec![0.0; 131072];
    let count = input.read(&mut samples);
    samples.truncate(count);
    samples
}

fn recovers(modulation: &ModulationConfig, framing: config::Framing) {
    recovers_payload(modulation, framing, PAYLOAD);
}

/// Returns the framing and payload of every frame that a channel with
/// `framing` decodes from `samples`, which are given to it `chunk_size` at
/// a time.
pub(super) fn receive(
    modulation: &ModulationConfig,
    framing: config::Framing,
    samples: &[f32],
    chunk_size: usize,
) -> Vec<(i32, Vec<u8>)> {
    let (frame_tx, mut frame_rx) = tokio::sync::broadcast::channel(16);
    crate::rx_thread::run_channel(
        &crate::rx_thread::Receiving {
            channel_id: "legacy-test".to_owned(),
            framings: vec![framing],
            stream: stream_for(modulation),
            receptions: twmodem::channel::receive::Receptions::default(),
        },
        modulation,
        &crate::rx_thread::DemodulatorEnd::holding(samples, chunk_size),
        frame_tx,
        &Arc::new(crate::sync::Mutex::new(crate::telemetry::ChannelTelemetry::new())),
    );
    let mut frames = Vec::new();
    while let Ok(frame) = frame_rx.try_recv() {
        frames.push((frame.framing, frame.payload.to_vec()));
    }
    frames
}

fn recovers_payload(
    modulation: &ModulationConfig,
    framing: config::Framing,
    payload: &'static [u8],
) {
    let samples = transmit(modulation.clone(), framing, payload);
    let sizes = match modulation {
        ModulationConfig::Qpsk(_) | ModulationConfig::Oqpsk(_) => [2, 1024],
        _ => [1, 1024],
    };
    for chunk_size in sizes {
        let frames: Vec<Vec<u8>> = receive(modulation, framing, &samples, chunk_size)
            .into_iter()
            .map(|(_, payload)| payload)
            .collect();
        assert_eq!(
            frames,
            vec![payload.to_vec()],
            "{modulation:?}/{framing:?}, chunk={chunk_size}"
        );
    }
}

#[test]
fn afsk_hdlc() {
    recovers(&ModulationConfig::Afsk1200(vec![]), config::Framing::Hdlc);
}

#[test]
fn afsk_fx25() {
    recovers(&ModulationConfig::Afsk1200(vec![]), config::Framing::Fx25);
}

#[test]
fn a_full_packet_queued_as_fx25_is_received_as_hdlc() {
    let packet: &'static [u8] = [&PAYLOAD[..16], &[b'x'; 255][..]].concat().leak();
    for modulation in [ModulationConfig::Afsk1200(vec![]), ModulationConfig::G3ruh9600] {
        let samples = transmit(modulation.clone(), config::Framing::Fx25, packet);
        assert_eq!(
            receive(&modulation, config::Framing::Hdlc, &samples, 1024),
            vec![(modem_api::Framing::Hdlc as i32, packet.to_vec())],
            "{modulation:?}"
        );
    }
}

#[test]
fn a_full_packet_queued_as_fx25_is_heard_by_a_channel_with_fx25_alone() {
    let packet: &'static [u8] = [&PAYLOAD[..16], &[b'x'; 255][..]].concat().leak();
    for modulation in [ModulationConfig::Afsk1200(vec![]), ModulationConfig::G3ruh9600] {
        let samples = transmit(modulation.clone(), config::Framing::Fx25, packet);
        assert_eq!(
            receive(&modulation, config::Framing::Fx25, &samples, 1024),
            vec![(modem_api::Framing::Hdlc as i32, packet.to_vec())],
            "{modulation:?}"
        );
    }
}

#[test]
fn a_packet_in_an_fx25_block_is_received_as_fx25() {
    for modulation in [ModulationConfig::Afsk1200(vec![]), ModulationConfig::G3ruh9600] {
        let samples = transmit(modulation.clone(), config::Framing::Fx25, PAYLOAD);
        assert_eq!(
            receive(&modulation, config::Framing::Fx25, &samples, 1024),
            vec![(modem_api::Framing::Fx25 as i32, PAYLOAD.to_vec())],
            "{modulation:?}"
        );
    }
}

#[test]
fn afsk_il2p() {
    recovers(
        &ModulationConfig::Afsk1200(vec![]),
        config::Framing::Il2p(config::TrailingCrc::Absent),
    );
}

#[test]
fn il2pc_frames_decode_with_the_crc() {
    let modulation = ModulationConfig::Afsk1200(vec![]);
    let il2pc = config::Framing::Il2p(config::TrailingCrc::Present);
    let samples = transmit(modulation.clone(), il2pc, PAYLOAD);
    assert_eq!(
        receive(&modulation, il2pc, &samples, 1024),
        vec![(modem_api::Framing::Il2pc as i32, PAYLOAD.to_vec())]
    );
}

#[test]
fn g3ruh_hdlc() {
    recovers(&ModulationConfig::G3ruh9600, config::Framing::Hdlc);
}

#[test]
fn g3ruh_fx25() {
    recovers(&ModulationConfig::G3ruh9600, config::Framing::Fx25);
}

#[test]
fn g3ruh_il2p() {
    recovers(&ModulationConfig::G3ruh9600, config::Framing::Il2p(config::TrailingCrc::Absent));
}

fn psk(oqpsk: bool, fec: twmodem::psk::coding::Code) -> ModulationConfig {
    let config = config::PskConfig {
        symbol_rate: 16000.0,
        rrc_alpha: 0.25,
        fec,
        baseband: twaudio::iq_adapter::IqMode::Direct,
    };
    if oqpsk { ModulationConfig::Oqpsk(config) } else { ModulationConfig::Qpsk(config) }
}

#[test]
fn finite_psk_packets_recover_without_another_transmission() {
    for oqpsk in [false, true] {
        for fec in [twmodem::psk::coding::Code::None, twmodem::psk::coding::Code::ViterbiK7] {
            for framing in [
                config::Framing::Hdlc,
                config::Framing::Fx25,
                config::Framing::Il2p(config::TrailingCrc::Absent),
            ] {
                recovers(&psk(oqpsk, fec), framing);
            }
        }
    }
}

#[test]
fn finite_dsss_packet_recovers_without_another_transmission() {
    recovers(&psk(true, twmodem::psk::coding::Code::None), config::Framing::Ieee802154);
}

fn ldpc_il2p(oqpsk: bool, rate: f32) {
    let psk = config::PskConfig {
        symbol_rate: rate,
        rrc_alpha: 0.25,
        fec: twmodem::psk::coding::Code::LdpcTc512,
        baseband: twaudio::iq_adapter::IqMode::Direct,
    };
    let modulation = if oqpsk { ModulationConfig::Oqpsk(psk) } else { ModulationConfig::Qpsk(psk) };
    recovers_payload(&modulation, config::Framing::Il2p(config::TrailingCrc::Absent), b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0\x00\xa1\x5b\x5d\x39\xb5\xbf\x90\xae\x88\x91\x79\x25\xc6\x3f\x45\xf3\x8c\x53\xb6\xc5\x08\xb7\x71\x6d\x52\x67\x16\x58\xf9\xb2\x9a");
}

#[test]
fn finite_oqpsk1600_ldpc_il2p_recovers_exact_first_frame() {
    ldpc_il2p(true, 1600.0);
}

#[test]
fn finite_qpsk16000_ldpc_il2p_recovers_exact_first_frame() {
    ldpc_il2p(false, 16000.0);
}
