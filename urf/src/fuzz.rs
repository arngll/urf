// SPDX-License-Identifier: ISC

use crate::monitor::Hop;
use crate::port;
use crate::station;

pub fn monitor(data: &[u8]) {
    use crate::monitor;
    use crate::monitor::wire::{How, Observed, Seen};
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
        |byte: u8| STATIONS[usize::from(byte % 4)].parse::<station::Id>().expect("a station");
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
    let frame = crate::monitor::Frame { src, dst, via, control, pid, info: bytes.collect() };
    let seen = Observed {
        port: "1".parse::<port::Name>().expect("a port"),
        at: jiff::Timestamp::UNIX_EPOCH,
        how: if flags & 16 != 0 { How::Transmitted(None) } else { How::Received(None) },
        octets: bytes::Bytes::new(),
        frame: monitor::wire::Frame::Ax25(Seen { frame, modulus_known: true }),
    };
    let _ = crate::monitor::DecodedFrame::read(&seen);
}
