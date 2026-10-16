// SPDX-License-Identifier: ISC

mod model;
mod properties;

use super::*;

fn test_key() -> Key {
    Key::from([0xCC; 32])
}

fn make_transfer() -> Transfer {
    Transfer {
        transfer_type: TransferType::File,
        direction: Direction::Push,
        filename: "test.txt".into(),
        total_size: 0,
        crc32: 0,
        compressed: false,
    }
}

#[test]
fn session_starts_ready() {
    let session = AbtpSession::new(&test_key());
    assert_eq!(session.state(), State::Ready);
}

#[test]
fn send_single_frame() {
    let mut session = AbtpSession::new(&test_key());
    session.begin_send(make_transfer()).unwrap();
    assert_eq!(session.state(), State::Sending);

    let sent = session.send_data(b"hello", true).unwrap();
    assert_eq!(sent.frames, 1);
    assert_eq!(session.state(), State::Ready);

    let actions = session.drain_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(&actions[0], Action::SendFrame(_)));
}

#[test]
fn send_multiple_frames_returns_to_ready() {
    let mut session = AbtpSession::new(&test_key());
    session.begin_send(make_transfer()).unwrap();

    session.send_data(b"chunk1", false).unwrap();
    assert_eq!(session.state(), State::Sending);

    session.send_data(b"chunk2", true).unwrap();
    assert_eq!(session.state(), State::Ready);

    let actions = session.drain_actions();
    assert_eq!(actions.len(), 2);
}

#[test]
fn receive_in_order() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);

    sender.begin_send(make_transfer()).unwrap();
    sender.send_data(b"data1", false).unwrap();
    sender.send_data(b"data2", true).unwrap();
    let send_actions = sender.drain_actions();

    receiver.begin_receive(make_transfer()).unwrap();
    for action in &send_actions {
        if let Action::SendFrame(frame_data) = action {
            receiver.receive_frame(frame_data).unwrap();
        }
    }

    let rx_actions = receiver.drain_actions();
    let payloads: Vec<&[u8]> = rx_actions
        .iter()
        .filter_map(|a| match a {
            Action::DeliverPayload(p) => Some(p.as_slice()),
            _ => None,
        })
        .collect();
    assert_eq!(payloads, vec![b"data1".as_slice(), b"data2".as_slice()]);

    // Should have a TransferComplete action.
    assert!(rx_actions.iter().any(|a| matches!(a, Action::TransferComplete { .. })));
    assert_eq!(receiver.state(), State::Ready);
}

#[test]
fn receive_out_of_order_buffers() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);

    sender.begin_send(make_transfer()).unwrap();
    sender.send_data(b"frame0", false).unwrap();
    sender.send_data(b"frame1", false).unwrap();
    sender.send_data(b"frame2", true).unwrap();
    let send_actions = sender.drain_actions();

    receiver.begin_receive(make_transfer()).unwrap();

    // Deliver frame2 first (out of order).
    if let Action::SendFrame(ref data) = send_actions[2] {
        receiver.receive_frame(data).unwrap();
    }
    // No payload delivered yet (waiting for frame0).
    assert!(receiver.drain_actions().iter().all(|a| !matches!(a, Action::DeliverPayload(_))));

    // Deliver frame0.
    if let Action::SendFrame(ref data) = send_actions[0] {
        receiver.receive_frame(data).unwrap();
    }
    // frame0 delivered, but frame1 still missing.
    let actions = receiver.drain_actions();
    assert_eq!(actions.iter().filter(|a| matches!(a, Action::DeliverPayload(_))).count(), 1);

    // Deliver frame1 — should trigger delivery of frame1 + buffered frame2.
    if let Action::SendFrame(ref data) = send_actions[1] {
        receiver.receive_frame(data).unwrap();
    }
    let actions = receiver.drain_actions();
    let payloads: Vec<&[u8]> = actions
        .iter()
        .filter_map(|a| match a {
            Action::DeliverPayload(p) => Some(p.as_slice()),
            _ => None,
        })
        .collect();
    assert_eq!(payloads, vec![b"frame1".as_slice(), b"frame2".as_slice()]);
    assert!(actions.iter().any(|a| matches!(a, Action::TransferComplete { .. })));
}

#[test]
fn retransmit_request() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);

    sender.begin_send(make_transfer()).unwrap();
    sender.send_data(b"f0", false).unwrap();
    sender.send_data(b"f1", false).unwrap();
    sender.send_data(b"f2", false).unwrap();
    sender.send_data(b"f3", true).unwrap();
    let _ = sender.drain_actions();

    receiver.begin_receive(make_transfer()).unwrap();
    let missing = receiver.request_retransmit(4).unwrap();
    assert_eq!(missing, vec![0, 1, 2, 3]);

    // The request should have produced a SendFrame action.
    let actions = receiver.drain_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(&actions[0], Action::SendFrame(_)));
}

#[test]
fn retransmit_response() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);

    sender.begin_send(make_transfer()).unwrap();
    sender.send_data(b"f0", false).unwrap();
    sender.send_data(b"f1", true).unwrap();
    let _ = sender.drain_actions();

    // Build a retransmit request for seq 0.
    let retx_payload = frame::encode_retransmit_request(&[0]);
    let retx_frame = Frame {
        header: FrameHeader {
            kind: Kind::Retransmit,
            direction: Direction::Pull,
            transfer_type: TransferType::File,
            seq: 0,
            retx_index: 0,
        },
        payload: retx_payload,
    };
    let retx_encoded = retx_frame.encode(&key);

    // Sender processes the retransmit request.
    sender.receive_frame(&retx_encoded).unwrap();
    let actions = sender.drain_actions();
    // Should resend frame 0.
    assert_eq!(actions.len(), 1);
    assert!(matches!(&actions[0], Action::SendFrame(_)));
}

#[test]
fn crc32_matches_between_sender_and_receiver() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);

    let data = b"CRC32 integrity test data";
    let expected_crc = {
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(data);
        hasher.finalize()
    };

    sender.begin_send(make_transfer()).unwrap();
    let finished = sender.send_data(data, true).unwrap();
    assert_eq!(finished.crc32, Some(expected_crc));

    let send_actions = sender.drain_actions();
    receiver.begin_receive(make_transfer()).unwrap();
    for action in &send_actions {
        if let Action::SendFrame(frame_data) = action {
            receiver.receive_frame(frame_data).unwrap();
        }
    }

    let rx_actions = receiver.drain_actions();
    let rx_crc = rx_actions
        .iter()
        .find_map(|a| match a {
            Action::TransferComplete { crc32 } => Some(*crc32),
            _ => None,
        })
        .unwrap();
    assert_eq!(rx_crc, expected_crc);
}

#[test]
fn wrong_session_key_rejects_frame() {
    let key_a = Key::from([0xAA; 32]);
    let key_b = Key::from([0xBB; 32]);
    let mut sender = AbtpSession::new(&key_a);
    let mut receiver = AbtpSession::new(&key_b);

    sender.begin_send(make_transfer()).unwrap();
    sender.send_data(b"mismatch", true).unwrap();
    let send_actions = sender.drain_actions();

    receiver.begin_receive(make_transfer()).unwrap();
    if let Action::SendFrame(ref data) = send_actions[0] {
        let result = receiver.receive_frame(data);
        assert!(result.is_err());
    }
}

#[test]
fn duplicate_frames_ignored() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);

    sender.begin_send(make_transfer()).unwrap();
    sender.send_data(b"data", true).unwrap();
    let send_actions = sender.drain_actions();

    receiver.begin_receive(make_transfer()).unwrap();

    // Deliver same frame twice.
    if let Action::SendFrame(ref data) = send_actions[0] {
        receiver.receive_frame(data).unwrap();
        receiver.receive_frame(data).unwrap();
    }

    let actions = receiver.drain_actions();
    let deliver_count = actions.iter().filter(|a| matches!(a, Action::DeliverPayload(_))).count();
    assert_eq!(deliver_count, 1, "duplicate frames should be ignored");
}

#[test]
fn stream_mode_bidirectional() {
    let key = test_key();
    let mut session = AbtpSession::new(&key);

    let transfer = Transfer {
        transfer_type: TransferType::Stream,
        direction: Direction::Bidirectional,
        ..Transfer::default()
    };
    session.begin_send(transfer).unwrap();
    session.send_data(b"command", true).unwrap();

    let actions = session.drain_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(&actions[0], Action::SendFrame(_)));
}

#[test]
fn end_to_end_with_cobs_framing() {
    use super::super::framing;

    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    // Sender produces frames.
    sender.begin_send(make_transfer()).unwrap();
    sender.send_data(b"hello ABTP", true).unwrap();
    let send_actions = sender.drain_actions();

    // COBS-encode and transmit over the "wire".
    let mut wire_bytes = Vec::new();
    for action in &send_actions {
        if let Action::SendFrame(frame_data) = action {
            wire_bytes.extend_from_slice(&framing::encode(frame_data));
        }
    }

    // Receiver deframes and processes.
    receiver.begin_receive(make_transfer()).unwrap();
    let mut buf = bytes::BytesMut::new();
    buf.extend_from_slice(&wire_bytes);
    let mut dec = framing::frames();
    let mut frames = Vec::new();
    while let Ok(Some(f)) = tokio_util::codec::Decoder::decode(&mut dec, &mut buf) {
        frames.push(f);
    }
    for frame_data in &frames {
        receiver.receive_frame(frame_data).unwrap();
    }

    let rx_actions = receiver.drain_actions();
    let payload = rx_actions
        .iter()
        .find_map(|a| match a {
            Action::DeliverPayload(p) => Some(p.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(payload, b"hello ABTP");
    assert!(rx_actions.iter().any(|a| matches!(a, Action::TransferComplete { .. })));
}

// ── usrv-ruv.1 ─────────────────────────────────────────────

fn frames_of(actions: &[Action], key: &Key) -> Vec<Frame> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::SendFrame(data) => Some(Frame::decode(data, key).unwrap()),
            _ => None,
        })
        .collect()
}

fn receive_all(receiver: &mut AbtpSession, actions: &[Action]) -> Vec<Action> {
    for action in actions {
        if let Action::SendFrame(data) = action {
            receiver.receive_frame(data).unwrap();
        }
    }
    receiver.drain_actions()
}

fn payloads(actions: &[Action]) -> Vec<u8> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::DeliverPayload(p) => Some(p.as_slice()),
            _ => None,
        })
        .flatten()
        .copied()
        .collect()
}

fn completions(actions: &[Action]) -> usize {
    actions.iter().filter(|a| matches!(a, Action::TransferComplete { .. })).count()
}

#[test]
fn eot_is_set_on_the_last_chunk_only() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let data = vec![0x5A; 2 * frame::MAX_PAYLOAD_LEN + 10];
    sender.begin_send(make_transfer()).unwrap();
    assert_eq!(sender.send_data(&data, true).unwrap().frames, 3);
    let actions = sender.drain_actions();

    let eots: Vec<bool> = frames_of(&actions, &key)
        .iter()
        .map(|f| matches!(f.header.kind, Kind::Data { eot: true, .. }))
        .collect();
    assert_eq!(eots, vec![false, false, true]);

    let mut receiver = AbtpSession::new(&key);
    receiver.begin_receive(make_transfer()).unwrap();
    let received = receive_all(&mut receiver, &actions);
    assert_eq!(payloads(&received), data);
    assert_eq!(completions(&received), 1);
    assert_eq!(receiver.state(), State::Ready);
}

#[test]
fn an_empty_last_send_still_ends_the_transfer() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    sender.begin_send(make_transfer()).unwrap();
    sender.send_data(b"body", false).unwrap();
    assert_eq!(sender.send_data(b"", true).unwrap().frames, 1);
    let actions = sender.drain_actions();
    let frames = frames_of(&actions, &key);
    assert_eq!(frames.len(), 2);
    assert!(frames[1].payload.is_empty());
    assert_eq!(frames[1].header.kind, Kind::Data { eot: true, compressed: false });

    let mut receiver = AbtpSession::new(&key);
    receiver.begin_receive(make_transfer()).unwrap();
    let received = receive_all(&mut receiver, &actions);
    assert_eq!(payloads(&received), b"body");
    assert_eq!(completions(&received), 1);
}

#[test]
fn a_call_in_the_wrong_state_is_an_error_not_a_panic() {
    let mut session = AbtpSession::new(&test_key());
    assert_eq!(
        session.send_data(b"x", true),
        Err(Error::WrongState { expected: State::Sending, actual: State::Ready })
    );
    session.begin_send(make_transfer()).unwrap();
    assert_eq!(
        session.begin_send(make_transfer()),
        Err(Error::WrongState { expected: State::Ready, actual: State::Sending })
    );
    assert_eq!(
        session.begin_receive(make_transfer()),
        Err(Error::WrongState { expected: State::Ready, actual: State::Sending })
    );
    assert_eq!(
        session.send_init(&make_transfer()),
        Err(Error::WrongState { expected: State::Ready, actual: State::Sending })
    );
    assert_eq!(session.state(), State::Sending);
}

#[test]
fn an_init_frame_for_another_transfer_mid_transfer_is_an_error() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    sender.send_init(&Transfer { filename: "other.txt".into(), ..make_transfer() }).unwrap();
    let init = sender.drain_actions();
    let mut receiver = AbtpSession::new(&key);
    receiver.begin_receive(make_transfer()).unwrap();
    let Action::SendFrame(data) = &init[0] else { panic!() };
    assert_eq!(
        receiver.receive_frame(data),
        Err(Error::WrongState { expected: State::Ready, actual: State::Receiving })
    );
}

fn report(missing: &[u16], progress: u16, key: &Key) -> Vec<u8> {
    Frame {
        header: FrameHeader {
            kind: Kind::Retransmit,
            direction: Direction::Pull,
            transfer_type: TransferType::File,
            seq: 0,
            retx_index: progress,
        },
        payload: frame::encode_retransmit_request(missing),
    }
    .encode(key)
}

fn seqs(actions: &[Action], key: &Key) -> Vec<u16> {
    frames_of(actions, key).iter().map(|f| f.header.seq).collect()
}

#[test]
fn the_retransmit_cache_forgets_what_the_receiver_has() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    sender.begin_send(make_transfer()).unwrap();
    for i in 0..10u8 {
        sender.send_data(&[i], i == 9).unwrap();
    }
    let _ = sender.drain_actions();
    sender.receive_frame(&report(&[], 5, &key)).unwrap();
    assert_eq!(sender.drain_actions(), vec![]);
    sender.receive_frame(&report(&[4, 5, 9], 5, &key)).unwrap();
    assert_eq!(seqs(&sender.drain_actions(), &key), vec![5, 9]);
}

#[test]
fn a_sender_holds_what_lies_past_the_window_until_the_receiver_reports_progress() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    sender.begin_send(make_transfer()).unwrap();
    for i in 0..WINDOW + 3 {
        sender.send_data(&[i as u8], i == WINDOW + 2).unwrap();
    }
    assert_eq!(seqs(&sender.drain_actions(), &key), (0..WINDOW).collect::<Vec<_>>());
    sender.receive_frame(&report(&[], 2, &key)).unwrap();
    assert_eq!(seqs(&sender.drain_actions(), &key), vec![WINDOW, WINDOW + 1]);
    sender.receive_frame(&report(&[3], 3, &key)).unwrap();
    assert_eq!(seqs(&sender.drain_actions(), &key), vec![3, WINDOW + 2]);
}

#[test]
fn a_receiver_reports_its_progress_every_half_window() {
    let key = test_key();
    let mut receiver = AbtpSession::new(&key);
    receiver.begin_receive(make_transfer()).unwrap();
    for seq in 0..WINDOW / 2 - 1 {
        receiver.receive_frame(&data_frame(seq, &key)).unwrap();
    }
    assert_eq!(sent_frames(&receiver.drain_actions()), vec![]);
    receiver.receive_frame(&data_frame(WINDOW / 2 - 1, &key)).unwrap();
    let reports = frames_of(&receiver.drain_actions(), &key);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].header.kind, Kind::Retransmit);
    assert_eq!(reports[0].header.retx_index, WINDOW / 2);
    assert_eq!(reports[0].payload, Vec::<u8>::new());
}

#[test]
fn a_frame_heard_again_draws_a_progress_report() {
    let key = test_key();
    let mut receiver = AbtpSession::new(&key);
    receiver.begin_receive(make_transfer()).unwrap();
    receiver.receive_frame(&data_frame(0, &key)).unwrap();
    receiver.receive_frame(&data_frame(1, &key)).unwrap();
    let _ = receiver.drain_actions();
    receiver.receive_frame(&data_frame(0, &key)).unwrap();
    let reports = frames_of(&receiver.drain_actions(), &key);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].header.kind, Kind::Retransmit);
    assert_eq!(reports[0].header.retx_index, 2);
    assert_eq!(reports[0].payload, Vec::<u8>::new());
}

#[test]
fn a_frame_past_a_gap_heard_again_asks_for_what_is_missing() {
    let key = test_key();
    let mut receiver = AbtpSession::new(&key);
    receiver.begin_receive(make_transfer()).unwrap();
    receiver.receive_frame(&data_frame(3, &key)).unwrap();
    assert_eq!(sent_frames(&receiver.drain_actions()), vec![]);
    receiver.receive_frame(&data_frame(3, &key)).unwrap();
    let asked = frames_of(&receiver.drain_actions(), &key);
    assert_eq!(asked.len(), 1);
    assert_eq!(frame::decode_retransmit_request(&asked[0].payload), Ok(vec![0, 1, 2]));
}

#[test]
fn a_sender_with_a_full_window_sends_its_last_frame_on_the_air_again_when_the_timer_fires() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    sender.begin_send(make_transfer()).unwrap();
    for i in 0..WINDOW + 1 {
        sender.send_data(&[i as u8], false).unwrap();
    }
    let _ = sender.drain_actions();
    sender.on_timeout();
    assert_eq!(seqs(&sender.drain_actions(), &key), vec![WINDOW - 1]);
}

#[test]
fn an_out_of_order_eot_asks_for_what_is_missing() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    sender.begin_send(make_transfer()).unwrap();
    sender.send_data(b"f0", false).unwrap();
    sender.send_data(b"f1", false).unwrap();
    sender.send_data(b"f2", true).unwrap();
    let sent = sender.drain_actions();

    let mut receiver = AbtpSession::new(&key);
    receiver.begin_receive(make_transfer()).unwrap();
    let Action::SendFrame(last) = &sent[2] else { panic!() };
    receiver.receive_frame(last).unwrap();
    let asked = frames_of(&receiver.drain_actions(), &key);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].header.kind, Kind::Retransmit);
    assert_eq!(frame::decode_retransmit_request(&asked[0].payload), Ok(vec![0, 1]));

    let received = receive_all(&mut receiver, &sent[..2]);
    assert_eq!(payloads(&received), b"f0f1f2");
    assert_eq!(completions(&received), 1);
}

#[test]
fn a_frame_too_far_ahead_is_dropped_and_the_gap_requested() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    sender.begin_send(make_transfer()).unwrap();
    for i in 0..=WINDOW + 1 {
        sender.send_data(&[i as u8], i == WINDOW + 1).unwrap();
    }
    sender.receive_frame(&report(&[], 2, &key)).unwrap();
    let sent = sender.drain_actions();

    let mut receiver = AbtpSession::new(&key);
    receiver.begin_receive(make_transfer()).unwrap();
    let Action::SendFrame(far) = &sent[WINDOW as usize + 1] else { panic!() };
    receiver.receive_frame(far).unwrap();
    let asked = frames_of(&receiver.drain_actions(), &key);
    assert_eq!(asked.len(), 1);
    assert_eq!(
        frame::decode_retransmit_request(&asked[0].payload),
        Ok((0..=WINDOW + 1).collect::<Vec<u16>>())
    );

    let received = receive_all(&mut receiver, &sent);
    assert_eq!(payloads(&received), (0..=WINDOW + 1).map(|i| i as u8).collect::<Vec<u8>>());
    assert_eq!(completions(&received), 1);
}

fn data_frame(seq: u16, key: &Key) -> Vec<u8> {
    Frame {
        header: FrameHeader {
            kind: Kind::Data { eot: false, compressed: false },
            direction: Direction::Push,
            transfer_type: TransferType::File,
            seq,
            retx_index: 0,
        },
        payload: vec![0],
    }
    .encode(key)
}

#[test]
fn the_farthest_requestable_frame_asks_for_the_gap_in_one_frame() {
    let key = test_key();
    let mut receiver = AbtpSession::new(&key);
    receiver.begin_receive(make_transfer()).unwrap();
    receiver.receive_frame(&data_frame(0x7FFE, &key)).unwrap();
    let asked = frames_of(&receiver.drain_actions(), &key);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].payload.len(), 65534);
    assert_eq!(
        frame::decode_retransmit_request(&asked[0].payload),
        Ok((0..=0x7FFE).collect::<Vec<u16>>())
    );
}

#[test]
fn a_frame_whose_gap_overflows_a_request_is_dropped() {
    let key = test_key();
    let mut receiver = AbtpSession::new(&key);
    receiver.begin_receive(make_transfer()).unwrap();
    receiver.receive_frame(&data_frame(0x7FFF, &key)).unwrap();
    assert_eq!(receiver.drain_actions(), Vec::new());
    assert_eq!(receiver.state(), State::Receiving);
}

// ── usrv-ruv.2 ─────────────────────────────────────────────

fn completed(actions: &[Action]) -> u32 {
    actions
        .iter()
        .find_map(|a| match a {
            Action::TransferComplete { crc32 } => Some(*crc32),
            _ => None,
        })
        .unwrap()
}

#[test]
fn an_acknowledgment_names_the_crc_of_what_arrived() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    sender.begin_send(make_transfer()).unwrap();
    let finished = sender.send_data(b"mail", true).unwrap();
    let sent = sender.drain_actions();
    receiver.begin_receive(make_transfer()).unwrap();
    let crc = completed(&receive_all(&mut receiver, &sent));
    assert_eq!(finished.crc32, Some(crc));

    receiver.acknowledge(crc).unwrap();
    let ack = receiver.drain_actions();
    let frames = frames_of(&ack, &key);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].header.kind, Kind::Ack);
    assert_eq!(frames[0].payload, crc.to_le_bytes());

    assert_eq!(receive_all(&mut sender, &ack), vec![Action::Acknowledged { crc32: crc }]);
    assert_eq!(sender.state(), State::Ready);
}

#[test]
fn a_refusal_names_its_reason() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    sender.begin_send(make_transfer()).unwrap();
    sender.send_data(b"mail", true).unwrap();
    receiver.begin_receive(make_transfer()).unwrap();
    receive_all(&mut receiver, &sender.drain_actions());

    receiver.refuse("no room").unwrap();
    let nak = receiver.drain_actions();
    let frames = frames_of(&nak, &key);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].header.kind, Kind::Nak);
    assert_eq!(frames[0].payload, b"no room");

    assert_eq!(receive_all(&mut sender, &nak), vec![Action::Refused("no room".into())]);
}

#[test]
fn a_receiver_may_refuse_mid_transfer_and_is_ready_again() {
    let key = test_key();
    let mut receiver = AbtpSession::new(&key);
    receiver.begin_receive(make_transfer()).unwrap();
    receiver.refuse("no room").unwrap();
    assert_eq!(receiver.state(), State::Ready);
    assert_eq!(frames_of(&receiver.drain_actions(), &key)[0].header.kind, Kind::Nak);
}

#[test]
fn acknowledging_while_receiving_is_an_error() {
    let mut receiver = AbtpSession::new(&test_key());
    receiver.begin_receive(make_transfer()).unwrap();
    assert_eq!(
        receiver.acknowledge(0),
        Err(Error::WrongState { expected: State::Ready, actual: State::Receiving })
    );
}

#[test]
fn a_short_acknowledgment_is_malformed() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let short = Frame {
        header: FrameHeader {
            kind: Kind::Ack,
            direction: Direction::Pull,
            transfer_type: TransferType::File,
            seq: 0,
            retx_index: 0,
        },
        payload: vec![1, 2],
    }
    .encode(&key);
    assert_eq!(
        sender.receive_frame(&short),
        Err(Error::Malformed("ACK holds 2 bytes, not a CRC-32".into()))
    );
}

// ── Transfer encode/decode ─────────────────────────────────

#[test]
fn transfer_round_trip() {
    let transfer = Transfer {
        transfer_type: TransferType::Mail,
        direction: Direction::Push,
        filename: "msg_12345.eml".into(),
        total_size: 4096,
        crc32: 0xDEADBEEF,
        compressed: true,
    };

    let encoded = transfer.encode();
    let decoded = Transfer::decode_init(&encoded).unwrap();
    assert_eq!(decoded, transfer);
}

#[test]
fn transfer_decode_empty_filename() {
    let transfer = Transfer {
        transfer_type: TransferType::Text,
        direction: Direction::Bidirectional,
        filename: String::new(),
        total_size: 0,
        crc32: 0,
        compressed: false,
    };

    let encoded = transfer.encode();
    let decoded = Transfer::decode_init(&encoded).unwrap();
    assert_eq!(decoded, transfer);
}

#[test]
fn transfer_decode_too_short() {
    let data = [0u8; 10];
    assert!(Transfer::decode_init(&data).is_none());
}

#[test]
fn transfer_decode_truncated_filename() {
    let transfer = Transfer { filename: "test.txt".into(), ..Transfer::default() };
    let mut encoded = transfer.encode();
    // Truncate inside the filename.
    encoded.truncate(20);
    assert!(Transfer::decode_init(&encoded).is_none());
}

// ── INIT frame handling ────────────────────────────────────

#[test]
fn send_init_produces_frame() {
    let key = test_key();
    let mut session = AbtpSession::new(&key);
    let transfer = make_transfer();

    session.send_init(&transfer).unwrap();
    let actions = session.drain_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(&actions[0], Action::SendFrame(_)));
    // Session should still be Ready.
    assert_eq!(session.state(), State::Ready);
}

#[test]
fn init_frame_triggers_transfer_requested() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    let transfer = make_transfer();

    // Sender sends INIT frame.
    sender.send_init(&transfer).unwrap();
    let init_actions = sender.drain_actions();
    let Action::SendFrame(init_frame) = &init_actions[0] else { panic!("expected SendFrame") };

    // Receiver processes INIT frame → TransferRequested.
    receiver.receive_frame(init_frame).unwrap();
    let rx_actions = receiver.drain_actions();
    assert_eq!(rx_actions.len(), 1);
    let requested = match &rx_actions[0] {
        Action::TransferRequested(t) => t,
        other => panic!("expected TransferRequested, got: {other:?}"),
    };
    assert_eq!(requested.transfer_type, TransferType::File);
    assert_eq!(requested.direction, Direction::Push);
    assert_eq!(requested.filename, "test.txt");
    // Receiver still Ready (hasn't called begin_receive yet).
    assert_eq!(receiver.state(), State::Ready);
}

#[test]
fn end_to_end_with_init_frame() {
    use super::super::framing;

    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    let transfer = make_transfer();

    // Step 1: Sender sends INIT.
    sender.send_init(&transfer).unwrap();

    // Step 2: Sender sends data.
    sender.begin_send(transfer.clone()).unwrap();
    sender.send_data(b"mail body", true).unwrap();
    let all_actions = sender.drain_actions();

    // COBS-encode everything onto the wire.
    let mut wire = Vec::new();
    for action in &all_actions {
        if let Action::SendFrame(data) = action {
            wire.extend_from_slice(&framing::encode(data));
        }
    }

    // Step 3: Receiver processes wire data.
    let mut buf = bytes::BytesMut::from(&wire[..]);
    let mut dec = framing::frames();
    let mut payloads = Vec::new();

    while let Ok(Some(frame_data)) = tokio_util::codec::Decoder::decode(&mut dec, &mut buf) {
        receiver.receive_frame(&frame_data).unwrap();
        for action in receiver.drain_actions() {
            match action {
                Action::TransferRequested(t) => {
                    // Accept the transfer.
                    receiver.begin_receive(t).unwrap();
                }
                Action::DeliverPayload(data) => {
                    payloads.push(data);
                }
                Action::TransferComplete { .. } => {}
                _ => {}
            }
        }
    }

    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0], b"mail body");
}

#[test]
fn an_init_payload_decodes_and_a_short_or_overrun_one_is_refused() {
    let transfer = Transfer {
        transfer_type: TransferType::Mail,
        direction: Direction::Push,
        filename: "12_N7LEM".into(),
        total_size: 512,
        crc32: 0xDEAD_BEEF,
        compressed: true,
    };
    let payload = transfer.encode();
    assert_eq!(Transfer::decode_init(&payload), Some(transfer));
    assert_eq!(Transfer::decode_init(&payload[..16]), None);
    let mut overrun = payload.clone();
    overrun[15] = 0xFF;
    assert_eq!(Transfer::decode_init(&overrun), None);
}

fn accept_all(receiver: &mut AbtpSession, actions: &[Action]) -> Vec<Action> {
    let mut out = Vec::new();
    for action in actions {
        if let Action::SendFrame(data) = action {
            receiver.receive_frame(data).unwrap();
            for heard in receiver.drain_actions() {
                if let Action::TransferRequested(transfer) = &heard {
                    receiver.begin_receive(transfer.clone()).unwrap();
                }
                out.push(heard);
            }
        }
    }
    out
}

fn sent_frames(actions: &[Action]) -> Vec<Action> {
    actions.iter().filter(|a| matches!(a, Action::SendFrame(_))).cloned().collect()
}

fn two_frame_transfer(sender: &mut AbtpSession) -> Vec<Action> {
    sender.send_init(&make_transfer()).unwrap();
    sender.begin_send(make_transfer()).unwrap();
    sender.send_data(b"f0", false).unwrap();
    sender.send_data(b"f1", true).unwrap();
    sender.drain_actions()
}

#[test]
fn a_sender_waiting_for_its_answer_sends_the_init_and_the_last_frame_again() {
    let mut sender = AbtpSession::new(&test_key());
    let sent = two_frame_transfer(&mut sender);
    sender.on_timeout();
    assert_eq!(sender.drain_actions(), vec![sent[0].clone(), sent[2].clone()]);
    sender.on_timeout();
    assert_eq!(sender.drain_actions(), vec![sent[0].clone(), sent[2].clone()]);
}

#[test]
fn a_sender_with_nothing_unanswered_sends_nothing_when_the_timer_fires() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    sender.on_timeout();
    assert_eq!(sender.drain_actions(), vec![]);

    let mut receiver = AbtpSession::new(&key);
    let sent = two_frame_transfer(&mut sender);
    let crc = completed(&accept_all(&mut receiver, &sent));
    receiver.acknowledge(crc).unwrap();
    receive_all(&mut sender, &receiver.drain_actions());
    sender.on_timeout();
    assert_eq!(sender.drain_actions(), vec![]);
}

#[test]
fn a_lost_last_frame_arrives_when_the_timer_fires() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    let sent = two_frame_transfer(&mut sender);
    let first = accept_all(&mut receiver, &sent[..2]);
    assert_eq!(payloads(&first), b"f0");

    sender.on_timeout();
    let again = accept_all(&mut receiver, &sender.drain_actions());
    assert_eq!(payloads(&again), b"f1");
    assert_eq!(completions(&again), 1);
    assert_eq!(sent_frames(&again), vec![]);
    assert_eq!(receiver.state(), State::Ready);
}

#[test]
fn a_lost_init_is_sent_again_and_what_went_unheard_is_asked_for() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    let sent = two_frame_transfer(&mut sender);
    assert_eq!(accept_all(&mut receiver, &sent[1..]), vec![]);

    sender.on_timeout();
    let heard = accept_all(&mut receiver, &sender.drain_actions());
    let asked = frames_of(&heard, &key);
    assert_eq!(asked.len(), 1);
    assert_eq!(frame::decode_retransmit_request(&asked[0].payload), Ok(vec![0]));

    let resent = receive_all(&mut sender, &sent_frames(&heard));
    let rest = accept_all(&mut receiver, &resent);
    assert_eq!(payloads(&rest), b"f0f1");
    assert_eq!(completions(&rest), 1);
}

#[test]
fn a_repeated_init_mid_transfer_is_ignored() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    let sent = two_frame_transfer(&mut sender);
    accept_all(&mut receiver, &sent[..2]);
    assert_eq!(accept_all(&mut receiver, &sent[..1]), vec![]);
    assert_eq!(receiver.state(), State::Receiving);
}

#[test]
fn a_repeated_init_after_the_answer_is_answered_again_and_the_sender_takes_one_answer() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    let sent = two_frame_transfer(&mut sender);
    let crc = completed(&accept_all(&mut receiver, &sent));
    receiver.acknowledge(crc).unwrap();
    let ack = receiver.drain_actions();

    sender.on_timeout();
    let again = accept_all(&mut receiver, &sender.drain_actions());
    assert_eq!(again, ack);

    assert_eq!(receive_all(&mut sender, &ack), vec![Action::Acknowledged { crc32: crc }]);
    assert_eq!(receive_all(&mut sender, &again), vec![]);
}

#[test]
fn a_repeated_init_before_the_answer_is_ignored() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    let sent = two_frame_transfer(&mut sender);
    completed(&accept_all(&mut receiver, &sent));
    assert_eq!(accept_all(&mut receiver, &sent), vec![]);
}

#[test]
fn a_refusal_is_given_again_to_a_repeated_init() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    let sent = two_frame_transfer(&mut sender);
    receiver
        .receive_frame(match &sent[0] {
            Action::SendFrame(init) => init,
            other => panic!("{other:?}"),
        })
        .unwrap();
    receiver.drain_actions();
    receiver.refuse("files are not taken here").unwrap();
    let nak = receiver.drain_actions();
    assert_eq!(accept_all(&mut receiver, &sent), nak);
}

#[test]
fn each_transfer_is_numbered_and_its_answer_names_it() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    for n in 0..3u16 {
        let sent = two_frame_transfer(&mut sender);
        assert_eq!(frames_of(&sent, &key)[0].header.seq, n);
        let crc = completed(&accept_all(&mut receiver, &sent));
        receiver.acknowledge(crc).unwrap();
        let ack = receiver.drain_actions();
        assert_eq!(frames_of(&ack, &key)[0].header.seq, n);
        assert_eq!(receive_all(&mut sender, &ack), vec![Action::Acknowledged { crc32: crc }]);
    }
}

#[test]
fn an_answer_to_an_earlier_transfer_is_ignored() {
    let key = test_key();
    let mut sender = AbtpSession::new(&key);
    let mut receiver = AbtpSession::new(&key);
    let sent = two_frame_transfer(&mut sender);
    let crc = completed(&accept_all(&mut receiver, &sent));
    receiver.acknowledge(crc).unwrap();
    let first_ack = receiver.drain_actions();
    receive_all(&mut sender, &first_ack);

    let sent = two_frame_transfer(&mut sender);
    assert_eq!(receive_all(&mut sender, &first_ack), vec![]);
    completed(&accept_all(&mut receiver, &sent));
    receiver.refuse("no room").unwrap();
    let nak = receiver.drain_actions();
    assert_eq!(receive_all(&mut sender, &first_ack), vec![]);
    assert_eq!(receive_all(&mut sender, &nak), vec![Action::Refused("no room".into())]);
}
