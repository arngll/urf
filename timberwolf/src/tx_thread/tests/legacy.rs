// SPDX-License-Identifier: MIT

use super::*;
use twaudio::backend::{AudioInput, loopback_pair};

const PAYLOAD: &[u8] =
    b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0legacy wire regression";

fn transmit(modulation: ModulationConfig, framing: config::Framing) -> Vec<f32> {
    let (output, mut input) = loopback_pair(131072);
    let (requests, receiver) = std::sync::mpsc::channel();
    let (reply, mut response) = tokio::sync::oneshot::channel();
    requests
        .send(TxRequest {
            payload: bytes::Bytes::from_static(PAYLOAD),
            framing,
            modulation: modulation.modulation_type(),
            reply,
        })
        .unwrap();
    drop(requests);
    run_tx(
        Transmitting {
            channel_id: "legacy-test".into(),
            modulations: vec![modulation],
            sample_rate: 48000,
            tx_delay: None,
            tx_tail: None,
        },
        Box::new(output),
        Box::new(crate::ptt::NoOpPtt),
        Arc::new(AtomicBool::new(false)),
        receiver,
    );
    assert!(matches!(response.try_recv().unwrap(), TxResult::Accepted));
    let mut samples = vec![0.0; 131072];
    let count = input.read(&mut samples);
    samples.truncate(count);
    samples
}

fn recovers(modulation: ModulationConfig, framing: config::Framing) {
    let samples = transmit(modulation.clone(), framing);
    let sizes = match modulation {
        ModulationConfig::Qpsk(_) | ModulationConfig::Oqpsk(_) => [2, 1024],
        _ => [1, 1024],
    };
    for chunk_size in sizes {
        let (audio_tx, audio_rx) = crossbeam_channel::unbounded();
        for chunk in samples.chunks(chunk_size) {
            audio_tx.send(Arc::from(chunk)).unwrap();
        }
        drop(audio_tx);
        let (frame_tx, mut frame_rx) = tokio::sync::broadcast::channel(16);
        crate::processing::run_channel(
            "legacy-test".into(),
            modulation.clone(),
            vec![framing],
            48000,
            audio_rx,
            frame_tx,
            Arc::new(std::sync::Mutex::new(
                crate::telemetry::ChannelTelemetry::new(),
            )),
            Arc::new(AtomicBool::new(false)),
        );
        let mut frames = Vec::new();
        while let Ok(frame) = frame_rx.try_recv() {
            frames.push(frame.payload);
        }
        assert_eq!(
            frames,
            vec![PAYLOAD.to_vec()],
            "{modulation:?}/{framing:?}, chunk={chunk_size}"
        );
    }
}

#[test]
fn afsk_hdlc() {
    recovers(ModulationConfig::Afsk1200(vec![]), config::Framing::Hdlc);
}

#[test]
fn afsk_fx25() {
    recovers(ModulationConfig::Afsk1200(vec![]), config::Framing::Fx25);
}

#[test]
fn afsk_il2p() {
    recovers(ModulationConfig::Afsk1200(vec![]), config::Framing::Il2p);
}

#[test]
fn g3ruh_hdlc() {
    recovers(ModulationConfig::G3ruh9600, config::Framing::Hdlc);
}

#[test]
fn g3ruh_fx25() {
    recovers(ModulationConfig::G3ruh9600, config::Framing::Fx25);
}

#[test]
fn g3ruh_il2p() {
    recovers(ModulationConfig::G3ruh9600, config::Framing::Il2p);
}

fn psk(oqpsk: bool, fec: config::FecType) -> ModulationConfig {
    let config = config::PskConfig {
        symbol_rate: 16000.0,
        rrc_alpha: 0.25,
        fec,
        baseband: config::BasebandMode::Direct,
    };
    if oqpsk {
        ModulationConfig::Oqpsk(config)
    } else {
        ModulationConfig::Qpsk(config)
    }
}

#[test]
#[ignore]
fn finite_psk_packets_recover_without_another_transmission() {
    for oqpsk in [false, true] {
        for fec in [config::FecType::None, config::FecType::ViterbiK7] {
            for framing in [
                config::Framing::Hdlc,
                config::Framing::Fx25,
                config::Framing::Il2p,
            ] {
                recovers(psk(oqpsk, fec), framing);
            }
        }
    }
}

#[test]
#[ignore]
fn finite_dsss_packet_recovers_without_another_transmission() {
    recovers(
        psk(true, config::FecType::None),
        config::Framing::Ieee802154,
    );
}
