// SPDX-License-Identifier: ISC

use crate::types::abtp::Key;

use crate::mail::fbb::bodies::Bodies;
use crate::mail::fbb::lzhuf::{self, Framing};
use crate::mail::fbb::{b2, proposal, sid, transfer};
use crate::mail::protocol::abtp::frame::{self, Frame};
use crate::mail::protocol::abtp::session::{AbtpSession, Transfer};
use crate::mail::protocol::abtp::{self, handshake};
use crate::mail::protocol::didadit::block::{self, Block, BlockType};
use crate::mail::protocol::didadit::framing;
use crate::mail::protocol::didadit::session::DidaditSession;

const LIMIT: usize = 1 << 20;

pub fn fbb_proposal(data: &[u8]) {
    let mut sum = proposal::Checksum::default();
    let text = String::from_utf8_lossy(data);
    for line in text.split(['\r', '\n']).filter(|line| !line.is_empty()) {
        if line.starts_with("F>") {
            let _ = sum.verify(line);
            sum = proposal::Checksum::default();
        } else if line.starts_with("FS") {
            let _ = proposal::parse_fs_line(line);
        } else if line.starts_with('[') {
            let _ = sid::parse_sid(line);
        } else {
            let _ = proposal::parse_proposal_line(line);
            sum.add_line(line);
        }
    }
}

pub fn fbb_transfer(data: &[u8]) {
    let mut rest = data;
    while let Ok((_, used)) = transfer::decode(rest) {
        if used == 0 || used > rest.len() {
            break;
        }
        rest = &rest[used..];
    }
}

pub fn b2(data: &[u8]) {
    if let Ok(em) = b2::Em::parse(data) {
        let _ = em.encode();
    }
}

pub fn lzhuf(data: &[u8]) {
    for framing in [Framing::B0, Framing::B1] {
        let _ = lzhuf::decompress(data, framing, LIMIT);
    }
    let message = proposal::parse_proposal_line("FB P N0CALL N0CALL N0CALL 1_N0CALL 100")
        .expect("an FB proposal");
    let encapsulated =
        proposal::parse_proposal_line("FC EM 1_N0CALL 100 100 0").expect("an FC proposal");
    for (bodies, proposal) in
        [(Bodies::B0, &message), (Bodies::B1, &message), (Bodies::B2, &encapsulated)]
    {
        let _ = bodies.unpack(proposal, String::new(), data);
    }
}

pub fn didadit(data: &[u8]) {
    if let Ok(decoded) = framing::decode(data) {
        blocks(&decoded);
    }
    blocks(data);
    let mut receiver = DidaditSession::new_receiver();
    receiver.on_connected();
    for chunk in chunks(data) {
        receiver.receive_bytes(chunk);
        let _ = receiver.drain_actions();
    }
    let _ = framing::encode(data);
}

fn blocks(data: &[u8]) {
    let Ok(Block { block_type, payload }) = Block::decode(data) else { return };
    match block_type {
        BlockType::Info => {
            let _ = block::decode_info(&payload);
        }
        BlockType::Start => {
            let _ = block::decode_start(&payload);
        }
        BlockType::Data => {
            let _ = block::decode_data(&payload);
        }
        BlockType::Req => {
            let _ = block::decode_req(&payload);
        }
        BlockType::Err => {
            let _ = block::decode_err(&payload);
        }
        _ => {}
    }
}

fn chunks(data: &[u8]) -> Vec<&[u8]> {
    let Some((&size, rest)) = data.split_first() else { return Vec::new() };
    rest.chunks(usize::from(size).max(1)).collect()
}

pub fn abtp(data: &[u8]) {
    let key = Key::from([0x5A; 32]);
    let _ = abtp::framing::decode(data);
    let _ = Frame::decode(data, &key);
    let _ = frame::decode_retransmit_request(data);
    let _ = Transfer::decode_init(data);
    let _ = handshake::hello(data);
    let _ = handshake::proof(data);
    let mut session = AbtpSession::new(&key);
    for unsigned in prefixed(data) {
        let mut signed = unsigned.to_vec();
        signed.extend_from_slice(&frame::compute_hmac(&key, unsigned));
        let _ = session.receive_frame(&signed);
        for action in session.drain_actions() {
            if let abtp::session::Action::TransferRequested(transfer) = action {
                let _ = session.begin_receive(transfer);
            }
        }
    }
}

fn prefixed(mut data: &[u8]) -> Vec<&[u8]> {
    let mut frames = Vec::new();
    while let Some((&len, rest)) = data.split_first() {
        let (frame, after) = rest.split_at(usize::from(len).min(rest.len()));
        frames.push(frame);
        data = after;
    }
    frames
}
