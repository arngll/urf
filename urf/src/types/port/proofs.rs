// SPDX-License-Identifier: ISC

use super::{Num, NumError};

#[kani::proof]
fn a_u16_is_a_port_exactly_when_it_is_not_zero() {
    let n: u16 = kani::any();
    let port = Num::new(n);
    assert_eq!(port.is_some(), n != 0);
    match Num::try_from(n) {
        Ok(tried) => {
            assert_eq!(Some(tried), port);
            assert_eq!(tried.get(), n);
            assert_eq!(u16::from(tried), n);
            assert_eq!(u32::from(tried), u32::from(n));
            assert_eq!(usize::from(tried), usize::from(n));
        }
        Err(e) => {
            assert!(port.is_none());
            assert!(matches!(e, NumError::Range(0)));
        }
    }
}

#[kani::proof]
fn a_u8_is_the_port_its_u16_is() {
    let n: u8 = kani::any();
    assert_eq!(Num::try_from(n).ok(), Num::try_from(u16::from(n)).ok());
}

#[kani::proof]
fn a_u32_is_a_port_exactly_when_it_is_from_1_to_65535() {
    let n: u32 = kani::any();
    match Num::try_from(n) {
        Ok(port) => {
            assert!((1..=65535).contains(&n));
            assert_eq!(u32::from(port), n);
        }
        Err(e) => {
            assert!(n == 0 || n > 65535);
            assert!(matches!(e, NumError::Range(m) if m == n));
        }
    }
}
