// SPDX-License-Identifier: ISC

use super::*;

fn control() -> impl Strategy<Value = ControlField> {
    use SupervisoryKind::{Rej, Rnr, Rr, Srej};
    use UnnumberedKind::{Disc, Dm, Frmr, Sabm, Sabme, Test, Ua, Ui, Xid};
    let seq = || (0u8..8).prop_map(|n| Seq::new(n, Modulus::Mod8).unwrap());
    let bit = || any::<(bool, bool)>().prop_map(|(set, command)| PollFinal::from_bit(set, command));
    prop_oneof![
        (seq(), seq(), any::<bool>()).prop_map(|(ns, nr, set)| ControlField::I {
            ns,
            nr,
            poll: Poll::from_bit(set),
        }),
        (prop::sample::select(vec![Rr, Rnr, Rej, Srej]), seq(), bit())
            .prop_map(|(kind, nr, poll_final)| ControlField::S { kind, nr, poll_final }),
        (prop::sample::select(vec![Sabm, Sabme, Disc, Dm, Ua, Frmr, Ui, Xid, Test]), bit())
            .prop_map(|(kind, poll_final)| ControlField::U { kind, poll_final }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_link_reads_the_frame_it_was_sent(
        src in any::<urf::station::Id>(), dst in any::<urf::station::Id>(),
        via in prop::collection::vec(any::<urf::station::Id>(), 0..=8),
        control in control(), pid in any::<u8>(), data in any::<Vec<u8>>(),
    ) {
        let frame = Frame::new(dst, src, control, Pid::from(pid), Bytes::new())
            .with_info(data.into()).with_digipeaters(&via);
        let addressed = Addressed::parse(&frame.encode()).unwrap();
        let (mut link, ..) = test_link_thread();
        prop_assert_eq!(link.read(addressed), Some(frame));
    }

    #[test]
    fn a_link_reads_or_refuses_any_addressed_frame(data in any::<Vec<u8>>(), body in any::<Vec<u8>>()) {
        let (mut link, ..) = test_link_thread();
        if let Ok(frame) = Addressed::parse(&data) {
            let _ = link.read(frame);
        }
        let header = sabm_frame().encode();
        let bytes = [&header[..14], &body].concat();
        if let Ok(frame) = Addressed::parse(&bytes) {
            let _ = link.read(frame);
        }
    }
}
