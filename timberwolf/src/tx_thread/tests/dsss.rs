// SPDX-License-Identifier: ISC

use super::*;
use twaudio::backend::{AudioInput, loopback_pair};

#[test]
fn ieee802154_request_spreads_every_byte_before_modulation() {
    let modulation = ModulationConfig::Oqpsk(config::PskConfig {
        symbol_rate: 16000.0,
        rrc_alpha: 0.25,
        fec: twmodem::psk::coding::Code::None,
        baseband: twaudio::iq_adapter::IqMode::Direct,
    });
    let sequences: [u32; 34] = [
        0xd9c3522e, 0xd9c3522e, 0xd9c3522e, 0xd9c3522e, 0xd9c3522e, 0xd9c3522e, 0xd9c3522e,
        0xd9c3522e, 0x9c3522ed, 0x7b8c9607, 0x77b8c960, 0xd9c3522e, 0xed9c3522, 0x22ed9c35,
        0x2ed9c352, 0x22ed9c35, 0x22ed9c35, 0x22ed9c35, 0x522ed9c3, 0x22ed9c35, 0x3522ed9c,
        0x22ed9c35, 0xc3522ed9, 0x22ed9c35, 0x9c3522ed, 0x22ed9c35, 0x8c96077b, 0x22ed9c35,
        0xb8c96077, 0x22ed9c35, 0xb8c96077, 0x8c96077b, 0xed9c3522, 0x2ed9c352,
    ];
    let chips: Vec<bool> = sequences
        .iter()
        .flat_map(|word| (0..32).rev().map(move |bit| word & (1 << bit) != 0))
        .collect();
    let expected = build_encoders(std::slice::from_ref(&modulation), stream_for(&modulation))
        .remove(&Modulation::Oqpsk)
        .unwrap()
        .burst(&chips, config::Framing::Ieee802154);
    let (output, mut input) = loopback_pair(4096);
    let (requests, receiver) = std::sync::mpsc::channel();
    let (reply, mut response) = tokio::sync::oneshot::channel();
    requests
        .send(TxRequest {
            payload: bytes::Bytes::from_static(b"123456789"),
            framing: config::Framing::Ieee802154,
            modulation: Modulation::Oqpsk,
            skip_persistence: false,
            deadline: None,
            reply,
        })
        .unwrap();
    drop(requests);
    run_tx(
        &Transmitting {
            channel_id: "dsss-test".into(),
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
    let mut actual = vec![0.0; 4096];
    let received = input.read(&mut actual);
    actual.truncate(received);
    assert_eq!(actual.len(), 3396);
    assert_eq!(actual, expected);
}
