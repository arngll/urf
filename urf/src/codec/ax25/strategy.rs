// SPDX-License-Identifier: ISC

use bytes::Bytes;
use proptest::prelude::*;
use urf_protocol::ax25::{ControlField, Modulus, Pid, Poll, SupervisoryKind, UnnumberedKind};
use urf_protocol::seq::Seq;

use super::xid::{Classes, HdlcOptions, XidParams};
use super::{Body, CommandResponse, Frame, Path, Unnumbered, poll_final};
use crate::codec::station::testing::wire_id;
use crate::codec::wire::Input;

/// Either modulus.
pub(crate) fn modulus() -> impl Strategy<Value = Modulus> {
    prop_oneof![Just(Modulus::Mod8), Just(Modulus::Mod128)]
}

/// A destination, a source and up to eight digipeaters.
pub(crate) fn path() -> impl Strategy<Value = Path> {
    (wire_id(), wire_id(), prop::collection::vec(wire_id(), 0..=8))
        .prop_map(|(dst, src, digipeaters)| Path { dst, src, digipeaters })
}

fn seq(modulus: Modulus) -> impl Strategy<Value = Seq<Modulus>> {
    (0..modulus.value()).prop_map(move |value| Seq::wrapping(value, modulus))
}

fn supervisory_kind() -> impl Strategy<Value = SupervisoryKind> {
    prop::sample::select(vec![
        SupervisoryKind::Rr,
        SupervisoryKind::Rnr,
        SupervisoryKind::Rej,
        SupervisoryKind::Srej,
    ])
}

fn unnumbered_kind() -> impl Strategy<Value = UnnumberedKind> {
    prop::sample::select(vec![
        UnnumberedKind::Sabm,
        UnnumberedKind::Sabme,
        UnnumberedKind::Disc,
        UnnumberedKind::Dm,
        UnnumberedKind::Ua,
        UnnumberedKind::Frmr,
        UnnumberedKind::Ui,
        UnnumberedKind::Xid,
        UnnumberedKind::Test,
    ])
}

/// A control field at `modulus`, its P/F bit read as a frame with
/// `cr` reads it.
fn control(modulus: Modulus, cr: CommandResponse) -> impl Strategy<Value = ControlField> {
    prop_oneof![
        (seq(modulus), seq(modulus), any::<bool>()).prop_map(move |(ns, nr, poll)| {
            ControlField::I { ns, nr, poll: Poll::from_bit(poll) }
        }),
        (supervisory_kind(), seq(modulus), any::<bool>()).prop_map(move |(kind, nr, bit)| {
            ControlField::S { kind, nr, poll_final: poll_final(bit, cr) }
        }),
        (unnumbered_kind(), any::<bool>())
            .prop_map(move |(kind, bit)| ControlField::U { kind, poll_final: poll_final(bit, cr) }),
    ]
}

/// A frame at `modulus` as the parser gives one back: an I or a UI
/// frame has a PID, and no other frame has one.
pub(crate) fn frame(modulus: Modulus) -> impl Strategy<Value = Frame> {
    path().prop_flat_map(move |path| {
        let cr = path.command_response();
        (Just(path), control(modulus, cr), any::<u8>(), prop::collection::vec(any::<u8>(), 0..64))
            .prop_map(|(path, control, pid, info)| {
                let pid = Pid::from(pid);
                let info = Bytes::from(info);
                let body = match control {
                    ControlField::I { ns, nr, poll } => Body::I { ns, nr, poll, pid, info },
                    ControlField::S { kind, nr, poll_final } => {
                        Body::S { kind, nr, poll_final, info }
                    }
                    ControlField::U { kind, poll_final } => {
                        let pid = [u8::from(pid)];
                        let kind = Unnumbered::read(kind, &mut Input::new(&pid))
                            .expect("a PID for a UI frame");
                        Body::U { kind, poll_final, info }
                    }
                };
                Frame { path, body }
            })
    })
}

/// XID parameters as a station could send them.  The classes keep
/// balanced ABM and the HDLC options the extended-address bit, which
/// is how the parser tells the order of each field's octets.
pub(crate) fn xid_params() -> impl Strategy<Value = XidParams> {
    (
        any::<u16>(),
        0u32..(1 << 24),
        any::<u16>(),
        any::<u8>(),
        any::<u32>(),
        any::<u8>(),
        any::<bool>(),
    )
        .prop_map(|(classes, options, i_field, window, ack, retries, compress)| XidParams {
            classes: Classes::from_bits_retain(classes) | Classes::ABM,
            hdlc_options: HdlcOptions::from_bits_retain(options) | HdlcOptions::EXTENDED_ADDRESS,
            i_field_length_rx: i_field,
            window_size_rx: window,
            ack_timer_ms: ack,
            retries,
            can_compress: compress,
        })
}
