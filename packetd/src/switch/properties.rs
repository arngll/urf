// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

use urf::ax25::codec::{Addressed, Frame, Unnumbered};
use urf_protocol::ax25::{Final, Pid};

fn read(frame: &Frame) -> Option<Unlinked> {
    Unlinked::read(&Addressed::parse(&frame.encode()).unwrap())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn an_unlinked_frame_is_ui_or_a_final_dm(
        src in any::<station::Id>(), dst in any::<station::Id>(), data in any::<Vec<u8>>(),
    ) {
        let frame = Frame::ui(dst, src, &[], Pid::NoLayer3, &data);
        let Some(Unlinked::Ui(ui)) = read(&frame) else { panic!("expected UI") };
        prop_assert_eq!(ui.info().as_ref(), data.as_slice());
        let dm = Frame::response_u(dst, src, Unnumbered::Dm, Final::Final);
        let Some(Unlinked::FinalDm(reply)) = read(&dm) else { panic!("expected final DM") };
        prop_assert_eq!(reply, dm);
        prop_assert!(read(&Frame::response_u(dst, src, Unnumbered::Dm, Final::NotFinal)).is_none());
    }

    #[test]
    fn any_addressed_frame_is_read_or_refused(bytes in any::<Vec<u8>>()) {
        if let Ok(frame) = Addressed::parse(&bytes) {
            let _ = Unlinked::read(&frame);
        }
        let header = Frame::ui("W1AW".parse().unwrap(), "N7LEM".parse().unwrap(), &[], Pid::NoLayer3, &[]).encode();
        let packet = [&header[..14], &bytes].concat();
        if let Ok(frame) = Addressed::parse(&packet) {
            let _ = Unlinked::read(&frame);
        }
    }
}
