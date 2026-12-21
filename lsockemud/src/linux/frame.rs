// SPDX-License-Identifier: ISC

use bytes::Bytes;
use rustix::io::Errno;
use urf::codec::station::{DecodeError, WireId};
use urf::codec::wire::Input;
use urf::types::ax25::{Frame, Hop};
use urf_protocol::ax25::{
    ControlField, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

const ADDRESS: usize = 7;
const MOST_ADDRESSES: usize = 10;
const FORMAT: u8 = 0x03;
const SUPERVISORY: u8 = 0x01;
const UNNUMBERED: u8 = 0x03;
const POLL_FINAL: u8 = 0x10;
const NS: u32 = 1;
const KIND: u32 = 2;
const NR: u32 = 5;
const SUPERVISORY_KINDS: [SupervisoryKind; 4] =
    [SupervisoryKind::Rr, SupervisoryKind::Rnr, SupervisoryKind::Rej, SupervisoryKind::Srej];

struct Body {
    control: ControlField,
    pid: Option<Pid>,
    info: Bytes,
}

pub(crate) fn encode(frame: &Frame) -> Vec<u8> {
    let command = is_command(frame.control);
    let mut octets = Vec::new();
    octets.extend(WireId::new(frame.dst, command).encode(false));
    octets.extend(WireId::new(frame.src, !command).encode(frame.via.is_empty()));
    for (at, hop) in frame.via.iter().enumerate() {
        octets.extend(WireId::new(hop.id, hop.repeated).encode(at + 1 == frame.via.len()));
    }
    octets.extend(control(frame.control));
    octets.extend(frame.pid.map(u8::from));
    octets.extend_from_slice(&frame.info);
    octets
}

pub(crate) fn decode(octets: &[u8]) -> Result<Frame, Errno> {
    let (addresses, rest) = addresses(octets)?;
    let [destination, source, digipeaters @ ..] = addresses.as_slice() else {
        return Err(Errno::INVAL);
    };
    let command = match (destination.c_or_h, source.c_or_h) {
        (true, false) => true,
        (false, true) => false,
        (true, true) | (false, false) => return Err(Errno::INVAL),
    };
    let Body { control, pid, info } = body(rest, command)?;
    let via = digipeaters.iter().map(|wire| Hop { id: wire.id, repeated: wire.c_or_h });
    Ok(Frame { src: source.id, dst: destination.id, via: via.collect(), control, pid, info })
}

fn is_command(control: ControlField) -> bool {
    match control {
        ControlField::I { .. } => true,
        ControlField::S { poll_final, .. } | ControlField::U { poll_final, .. } => {
            matches!(poll_final, PollFinal::Poll(_))
        }
    }
}

pub(crate) fn control(control: ControlField) -> Vec<u8> {
    match control {
        ControlField::I { ns, nr, poll } => numbered(ns.value() << NS, nr, poll.is_set()),
        ControlField::S { kind, nr, poll_final } => {
            numbered(SUPERVISORY | (kind as u8) << KIND, nr, poll_final.is_set())
        }
        ControlField::U { kind, poll_final } => {
            vec![kind as u8 | poll_final_bit(poll_final.is_set())]
        }
    }
}

fn numbered(low: u8, nr: Seq, set: bool) -> Vec<u8> {
    match nr.modulus() {
        Modulus::Mod8 => vec![low | poll_final_bit(set) | nr.value() << NR],
        Modulus::Mod128 => vec![low, nr.value() << NS | u8::from(set)],
    }
}

fn poll_final_bit(set: bool) -> u8 {
    if set { POLL_FINAL } else { 0 }
}

fn addresses(octets: &[u8]) -> Result<(Vec<WireId>, &[u8]), Errno> {
    let mut read = Vec::new();
    let (subfields, _) = octets.as_chunks::<ADDRESS>();
    for subfield in subfields.iter().take(MOST_ADDRESSES) {
        let parsed = WireId::parser::<DecodeError>(&mut Input::new(&subfield[..]));
        let (wire, last) = parsed.map_err(|_| Errno::INVAL)?;
        read.push(wire);
        if last {
            let rest = &octets[read.len() * ADDRESS..];
            return Ok((read, rest));
        }
    }
    Err(Errno::INVAL)
}

fn body(octets: &[u8], command: bool) -> Result<Body, Errno> {
    let (&first, rest) = octets.split_first().ok_or(Errno::INVAL)?;
    let control = control_mod8(first, command)?;
    let carries_pid = matches!(
        control,
        ControlField::I { .. } | ControlField::U { kind: UnnumberedKind::Ui, .. }
    );
    if !carries_pid {
        return Ok(Body { control, pid: None, info: Bytes::copy_from_slice(rest) });
    }
    let (&pid, info) = rest.split_first().ok_or(Errno::INVAL)?;
    Ok(Body { control, pid: Some(Pid::from(pid)), info: Bytes::copy_from_slice(info) })
}

fn control_mod8(octet: u8, command: bool) -> Result<ControlField, Errno> {
    let set = octet & POLL_FINAL != 0;
    let nr = Seq::wrapping(octet >> NR, Modulus::Mod8);
    let poll_final = PollFinal::from_bit(set, command);
    match octet & FORMAT {
        SUPERVISORY => {
            let kind = SUPERVISORY_KINDS[usize::from(octet >> KIND & 0x03)];
            Ok(ControlField::S { kind, nr, poll_final })
        }
        UNNUMBERED => {
            let kind = UnnumberedKind::from_repr(octet & !POLL_FINAL).ok_or(Errno::INVAL)?;
            Ok(ControlField::U { kind, poll_final })
        }
        _ if command => {
            let ns = Seq::wrapping(octet >> NS, Modulus::Mod8);
            Ok(ControlField::I { ns, nr, poll: Poll::from_bit(set) })
        }
        _ => Err(Errno::INVAL),
    }
}

#[cfg(test)]
mod tests;
