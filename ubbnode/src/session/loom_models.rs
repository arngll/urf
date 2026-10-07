// SPDX-License-Identifier: ISC

use std::num::NonZeroU16;

use super::Paclen;

fn length(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).expect("a length")
}

#[test]
fn a_write_is_cut_at_one_paclen_however_paclen_changes_during_it() {
    loom::model(|| {
        let paclen = Paclen::default();
        let setting = {
            let paclen = paclen.clone();
            loom::thread::spawn(move || paclen.set(length(128)))
        };
        let data = [0u8; 300];
        let cut: Vec<usize> = paclen.pieces(&data).map(|piece| piece.len()).collect();
        setting.join().expect("the setting thread");
        assert!(cut == [300] || cut == [128, 128, 44], "a write was cut as {cut:?}");
        assert_eq!(paclen.get(), Some(length(128)));
    });
}

#[test]
fn two_paclens_set_at_once_leave_one_of_them() {
    loom::model(|| {
        let paclen = Paclen::default();
        let setting = {
            let paclen = paclen.clone();
            loom::thread::spawn(move || paclen.set(length(64)))
        };
        paclen.set(length(128));
        setting.join().expect("the setting thread");
        let left = paclen.get();
        assert!(left == Some(length(64)) || left == Some(length(128)), "paclen is {left:?}");
    });
}
