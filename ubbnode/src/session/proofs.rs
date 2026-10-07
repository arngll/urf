// SPDX-License-Identifier: ISC

use super::PortSet;
use urf::types::port;

fn any_port() -> port::Num {
    let n: u16 = kani::any();
    kani::assume(n != 0);
    port::Num::new(n).unwrap()
}

#[kani::proof]
fn a_port_from_1_to_16_joins_the_set_by_its_bit_and_no_other_port_does() {
    let set = PortSet(kani::any());
    let port = any_port();
    let n = port.get();
    match set.with(port) {
        Some(joined) => {
            assert!(n <= 16);
            assert_eq!(joined.0, set.0 | (1 << (n - 1)));
            assert!(joined.contains(port));
        }
        None => {
            assert!(n > 16);
        }
    }
}

#[kani::proof]
fn a_set_holds_a_port_exactly_when_the_ports_bit_is_set() {
    let set = PortSet(kani::any());
    let port = any_port();
    let n = port.get();
    assert_eq!(set.contains(port), n <= 16 && set.0 & (1 << (n - 1)) != 0);
    assert_eq!(set.is_empty(), set.0 == 0);
}
