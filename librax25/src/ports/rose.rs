// SPDX-License-Identifier: ISC

use libc::sa_family_t;

use super::{Fields, HARDWARE_ADDRESS, NotAPort, Protocol};
use crate::rose::Address;

#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Rose;

impl Protocol for Rose {
    const INTERFACE_TYPE: sa_family_t = libc::ARPHRD_ROSE;
    const KEEPS_A_PORT_WITHOUT_ITS_INTERFACE: bool = false;

    type Address = Address;
    type Settings = ();

    fn parse_address(field: &[u8]) -> Result<Address, NotAPort> {
        Address::parse(field).map_err(|why| {
            let field = field.escape_ascii();
            NotAPort::Address(format!("\"{field}\" is not a ROSE address: {why}"))
        })
    }

    fn parse_settings(_: &mut Fields<'_>) -> Result<(), NotAPort> {
        Ok(())
    }

    fn hardware_address(octets: [u8; HARDWARE_ADDRESS]) -> Address {
        let [a, b, c, d, e, ..] = octets;
        Address([a, b, c, d, e])
    }

    fn is_same_address(one: Address, other: Address) -> bool {
        one == other
    }
}
