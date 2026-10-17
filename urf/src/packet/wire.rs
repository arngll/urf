// SPDX-License-Identifier: ISC

use bytes::Bytes;
use packet_api::v1;
use urf_protocol::ax25::{
    ControlField, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

use super::{Frame, Hop};
use crate::types::{arngll, netrom, rose, station};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {why}")]
pub struct Malformed {
    field: &'static str,
    why: String,
}

impl Malformed {
    fn new(field: &'static str, why: impl ToString) -> Self {
        Self { field, why: why.to_string() }
    }

    pub(super) fn of(field: &'static str, why: impl ToString) -> Self {
        Self::new(field, why)
    }

    pub(super) fn absent(field: &'static str) -> Self {
        Self::new(field, "is absent")
    }

    pub fn field(&self) -> &'static str {
        self.field
    }
}

impl TryFrom<&v1::ax25::Address> for station::Id {
    type Error = Malformed;

    fn try_from(address: &v1::ax25::Address) -> Result<Self, Malformed> {
        let call = station::Callsign::new(&address.callsign)
            .map_err(|why| Malformed::new("callsign", why))?;
        let ssid = u8::try_from(address.ssid)
            .ok()
            .and_then(station::Ssid::from_repr)
            .ok_or_else(|| Malformed::new("ssid", format!("{} is not 0 to 15", address.ssid)))?;
        Ok(Self::new(call, ssid))
    }
}

impl From<station::Id> for v1::ax25::Address {
    fn from(id: station::Id) -> Self {
        Self { callsign: id.callsign().to_string(), ssid: u32::from(u8::from(id.ssid())) }
    }
}

impl TryFrom<&v1::netrom::Alias> for netrom::Alias {
    type Error = Malformed;

    fn try_from(alias: &v1::netrom::Alias) -> Result<Self, Malformed> {
        Self::new(alias.alias.trim_end_matches(' '))
            .ok_or_else(|| Malformed::new("alias", format!("{:?} is not an alias", alias.alias)))
    }
}

impl From<netrom::Alias> for v1::netrom::Alias {
    fn from(alias: netrom::Alias) -> Self {
        Self { alias: alias.as_str().to_owned() }
    }
}

const DNIC_DIGITS: usize = 4;

impl TryFrom<&v1::rose::Address> for rose::Address {
    type Error = Malformed;

    fn try_from(address: &v1::rose::Address) -> Result<Self, Malformed> {
        Ok(Self::from_parts(digits("dnic", &address.dnic)?, digits("number", &address.number)?))
    }
}

fn digits<const N: usize>(field: &'static str, text: &str) -> Result<[rose::Digit; N], Malformed> {
    let refused = || Malformed::new(field, format!("{text:?} is not {N} digits"));
    let digits: Vec<rose::Digit> =
        text.bytes().map(rose::Digit::of_ascii).collect::<Option<_>>().ok_or_else(refused)?;
    digits.try_into().map_err(|_| refused())
}

impl From<rose::Address> for v1::rose::Address {
    fn from(address: rose::Address) -> Self {
        let digits = address.digits();
        let (dnic, number) = digits.split_at(DNIC_DIGITS);
        Self { dnic: dnic.to_owned(), number: number.to_owned() }
    }
}

impl TryFrom<&v1::arngll::Address> for arngll::Address {
    type Error = Malformed;

    fn try_from(address: &v1::arngll::Address) -> Result<Self, Malformed> {
        Self::parse(&address.address).map_err(|why| Malformed::new("address", why))
    }
}

impl From<arngll::Address> for v1::arngll::Address {
    fn from(address: arngll::Address) -> Self {
        Self { address: address.to_string() }
    }
}

fn station(
    address: Option<&v1::ax25::Address>,
    field: &'static str,
) -> Result<station::Id, Malformed> {
    station::Id::try_from(address.ok_or_else(|| Malformed::absent(field))?)
}

fn modulus(frame: &v1::ax25::Frame) -> Result<Modulus, Malformed> {
    match frame.modulus() {
        v1::ax25::Modulus::Modulus8 => Ok(Modulus::Mod8),
        v1::ax25::Modulus::Modulus128 => Ok(Modulus::Mod128),
        v1::ax25::Modulus::Unspecified => Err(Malformed::absent("modulus")),
    }
}

fn seq(n: u32, modulus: Modulus, field: &'static str) -> Result<Seq, Malformed> {
    u8::try_from(n).ok().and_then(|n| Seq::new(n, modulus)).ok_or_else(|| {
        Malformed::new(field, format!("{n} is not under modulus {}", modulus.value()))
    })
}

fn supervisory(kind: v1::ax25::supervisory::Kind) -> Result<SupervisoryKind, Malformed> {
    use v1::ax25::supervisory::Kind;
    Ok(match kind {
        Kind::Rr => SupervisoryKind::Rr,
        Kind::Rnr => SupervisoryKind::Rnr,
        Kind::Rej => SupervisoryKind::Rej,
        Kind::Srej => SupervisoryKind::Srej,
        Kind::Unspecified => return Err(Malformed::absent("control.s.kind")),
    })
}

fn wire_supervisory(kind: SupervisoryKind) -> v1::ax25::supervisory::Kind {
    use v1::ax25::supervisory::Kind;
    match kind {
        SupervisoryKind::Rr => Kind::Rr,
        SupervisoryKind::Rnr => Kind::Rnr,
        SupervisoryKind::Rej => Kind::Rej,
        SupervisoryKind::Srej => Kind::Srej,
    }
}

fn unnumbered(kind: v1::ax25::unnumbered::Kind) -> Result<UnnumberedKind, Malformed> {
    use v1::ax25::unnumbered::Kind;
    Ok(match kind {
        Kind::Sabm => UnnumberedKind::Sabm,
        Kind::Sabme => UnnumberedKind::Sabme,
        Kind::Disc => UnnumberedKind::Disc,
        Kind::Dm => UnnumberedKind::Dm,
        Kind::Ua => UnnumberedKind::Ua,
        Kind::Frmr => UnnumberedKind::Frmr,
        Kind::Ui => UnnumberedKind::Ui,
        Kind::Xid => UnnumberedKind::Xid,
        Kind::Test => UnnumberedKind::Test,
        Kind::Unspecified => return Err(Malformed::absent("control.u.kind")),
    })
}

fn wire_unnumbered(kind: UnnumberedKind) -> v1::ax25::unnumbered::Kind {
    use v1::ax25::unnumbered::Kind;
    match kind {
        UnnumberedKind::Sabm => Kind::Sabm,
        UnnumberedKind::Sabme => Kind::Sabme,
        UnnumberedKind::Disc => Kind::Disc,
        UnnumberedKind::Dm => Kind::Dm,
        UnnumberedKind::Ua => Kind::Ua,
        UnnumberedKind::Frmr => Kind::Frmr,
        UnnumberedKind::Ui => Kind::Ui,
        UnnumberedKind::Xid => Kind::Xid,
        UnnumberedKind::Test => Kind::Test,
    }
}

fn control(frame: &v1::ax25::Frame) -> Result<ControlField, Malformed> {
    use v1::ax25::control::Kind;
    let control = frame
        .control
        .as_ref()
        .and_then(|c| c.kind.as_ref())
        .ok_or_else(|| Malformed::absent("control"))?;
    Ok(match control {
        Kind::I(i) => {
            let modulus = modulus(frame)?;
            ControlField::I {
                ns: seq(i.ns, modulus, "control.i.ns")?,
                nr: seq(i.nr, modulus, "control.i.nr")?,
                poll: Poll::from_bit(i.poll),
            }
        }
        Kind::S(s) => ControlField::S {
            kind: supervisory(s.kind())?,
            nr: seq(s.nr, modulus(frame)?, "control.s.nr")?,
            poll_final: PollFinal::from_bit(s.poll_final, frame.command),
        },
        Kind::U(u) => ControlField::U {
            kind: unnumbered(u.kind())?,
            poll_final: PollFinal::from_bit(u.poll_final, frame.command),
        },
    })
}

fn command(control: ControlField) -> bool {
    match control {
        ControlField::I { .. } => true,
        ControlField::S { poll_final, .. } | ControlField::U { poll_final, .. } => {
            matches!(poll_final, PollFinal::Poll(_))
        }
    }
}

fn wire_modulus(control: ControlField) -> v1::ax25::Modulus {
    let modulus = match control {
        ControlField::I { ns, .. } => ns.modulus(),
        ControlField::S { nr, .. } => nr.modulus(),
        ControlField::U { .. } => return v1::ax25::Modulus::Unspecified,
    };
    match modulus {
        Modulus::Mod8 => v1::ax25::Modulus::Modulus8,
        Modulus::Mod128 => v1::ax25::Modulus::Modulus128,
    }
}

fn wire_control(control: ControlField) -> v1::ax25::Control {
    use v1::ax25::control::Kind;
    let kind = match control {
        ControlField::I { ns, nr, poll } => Kind::I(v1::ax25::Information {
            ns: u32::from(ns.value()),
            nr: u32::from(nr.value()),
            poll: poll.is_set(),
        }),
        ControlField::S { kind, nr, poll_final } => Kind::S(v1::ax25::Supervisory {
            kind: wire_supervisory(kind).into(),
            nr: u32::from(nr.value()),
            poll_final: poll_final.is_set(),
        }),
        ControlField::U { kind, poll_final } => Kind::U(v1::ax25::Unnumbered {
            kind: wire_unnumbered(kind).into(),
            poll_final: poll_final.is_set(),
        }),
    };
    v1::ax25::Control { kind: Some(kind) }
}

impl TryFrom<&v1::ax25::Frame> for Frame {
    type Error = Malformed;

    fn try_from(frame: &v1::ax25::Frame) -> Result<Self, Malformed> {
        let via = frame
            .via
            .iter()
            .map(|hop| {
                Ok(Hop { id: station(hop.address.as_ref(), "via")?, repeated: hop.repeated })
            })
            .collect::<Result<_, Malformed>>()?;
        let pid = frame.pid.map(byte).transpose()?.map(Pid::from);
        Ok(Self {
            src: station(frame.source.as_ref(), "source")?,
            dst: station(frame.destination.as_ref(), "destination")?,
            via,
            control: control(frame)?,
            pid,
            info: Bytes::copy_from_slice(&frame.info),
        })
    }
}

impl From<&Frame> for v1::ax25::Frame {
    fn from(frame: &Frame) -> Self {
        Self {
            destination: Some(frame.dst.into()),
            source: Some(frame.src.into()),
            via: frame
                .via
                .iter()
                .map(|hop| v1::ax25::Digipeater {
                    address: Some(hop.id.into()),
                    repeated: hop.repeated,
                })
                .collect(),
            command: command(frame.control),
            control: Some(wire_control(frame.control)),
            modulus: wire_modulus(frame.control).into(),
            pid: frame.pid.map(|pid| u32::from(u8::from(pid))),
            info: frame.info.to_vec(),
        }
    }
}

fn byte(pid: u32) -> Result<u8, Malformed> {
    u8::try_from(pid).map_err(|_| Malformed::new("pid", format!("{pid} is not 0 to 255")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientPid(u8);

impl TryFrom<u32> for ClientPid {
    type Error = Malformed;

    fn try_from(pid: u32) -> Result<Self, Malformed> {
        let byte = byte(pid)?;
        match Pid::from(byte).owner() {
            Some(owner) => {
                Err(Malformed::new("pid", format!("{byte:#04X} is the implementation's ({owner})")))
            }
            None => Ok(Self(byte)),
        }
    }
}

impl From<ClientPid> for u32 {
    fn from(pid: ClientPid) -> Self {
        u32::from(pid.0)
    }
}

impl From<ClientPid> for Pid {
    fn from(pid: ClientPid) -> Self {
        Self::from(pid.0)
    }
}
