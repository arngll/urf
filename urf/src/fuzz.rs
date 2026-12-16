// SPDX-License-Identifier: ISC

use crate::types::abtp::Key;
use crate::types::ax25::Hop;
use crate::types::{port, station};

use crate::mail::abtp::frame::{self, Frame};
use crate::mail::abtp::session::{AbtpSession, Transfer};
use crate::mail::abtp::{self, handshake};
use crate::mail::didadit::block::{self, Block, BlockType};
use crate::mail::didadit::session::DidaditSession;
use crate::mail::fbb::bodies::Bodies;
use crate::mail::fbb::lzhuf::{self, Framing};
use crate::mail::fbb::{b2, proposal, sid, transfer};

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
    blocks(&crate::circuit::unescaped(data));
    blocks(data);
    let mut receiver = DidaditSession::new_receiver();
    receiver.on_connected();
    for chunk in chunks(data) {
        receiver.receive_bytes(chunk);
        let _ = receiver.drain_actions();
    }
    let _ = crate::circuit::fended(data);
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
    let _ = cobs::decode_vec(data);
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

pub fn monitor(data: &[u8]) {
    use crate::wire::monitor::{self, How, Observed, Seen};
    use urf_protocol::ax25::{
        ControlField, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
    };
    const STATIONS: [&str; 4] = ["N7LEM", "W1AW-5", "KF7HVM-15", "NODES"];
    const SUPERVISORY: [SupervisoryKind; 4] =
        [SupervisoryKind::Rr, SupervisoryKind::Rnr, SupervisoryKind::Rej, SupervisoryKind::Srej];
    const UNNUMBERED: [UnnumberedKind; 9] = [
        UnnumberedKind::Sabm,
        UnnumberedKind::Sabme,
        UnnumberedKind::Disc,
        UnnumberedKind::Dm,
        UnnumberedKind::Ua,
        UnnumberedKind::Frmr,
        UnnumberedKind::Ui,
        UnnumberedKind::Xid,
        UnnumberedKind::Test,
    ];
    let station =
        |byte: u8| station::Id::parse(STATIONS[usize::from(byte % 4)]).expect("a station");
    let mut bytes = data.iter().copied();
    let mut next = || bytes.next().unwrap_or(0);
    let (src, dst) = (station(next()), station(next()));
    let via = (0..next() % 9)
        .map(|_| {
            let byte = next();
            Hop { id: station(byte), repeated: byte & 0x80 != 0 }
        })
        .collect();
    let (kind, a, b, flags) = (next(), next(), next(), next());
    let modulus = if flags & 1 == 0 { Modulus::Mod8 } else { Modulus::Mod128 };
    let poll_final = PollFinal::from_bit(flags & 2 != 0, flags & 4 != 0);
    let control = match kind % 3 {
        0 => ControlField::I {
            ns: Seq::wrapping(a, modulus),
            nr: Seq::wrapping(b, modulus),
            poll: Poll::from_bit(flags & 2 != 0),
        },
        1 => ControlField::S {
            kind: SUPERVISORY[usize::from(a % 4)],
            nr: Seq::wrapping(b, modulus),
            poll_final,
        },
        _ => ControlField::U { kind: UNNUMBERED[usize::from(a % 9)], poll_final },
    };
    let pid = (flags & 8 != 0).then(|| Pid::from(next()));
    let frame = crate::types::ax25::Frame { src, dst, via, control, pid, info: bytes.collect() };
    let seen = Observed {
        port: port::Name::parse("1").expect("a port"),
        at: jiff::Timestamp::UNIX_EPOCH,
        how: if flags & 16 != 0 { How::Transmitted(None) } else { How::Received(None) },
        frame: monitor::Frame::Ax25(Seen { frame, modulus_known: true }),
    };
    let _ = crate::monitor::DecodedFrame::read(&seen);
}
