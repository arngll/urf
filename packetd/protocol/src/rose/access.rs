// SPDX-License-Identifier: ISC

//! ROSE user access by digipeater path: a user's TNC names a ROSE
//! switch as a digipeater and the called address in the fields after
//! it, `C VE7APU V N2DSY-3,3020,617385`, a four-digit DNIC field when
//! the address is in another network, then the six-digit national
//! field (W2VY, "The ROSE X.25 Packet Switch", 1989, Addressing).  The
//! switch answers the link as its destination and places the call.
//! Callsigns after the address are the called side's digipeaters, as
//! Linux sends them in the national digipeater facility
//! (`FAC_NATIONAL_DIGIS`, `net/rose/rose_subr.c`).
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md), rose.

use urf::types::station;

use urf::types::rose::Address;
use urf::types::rose::Digit;

/// A call a user asks for by digipeater path: the address called, its
/// DNIC when the user named one, and the digipeaters on the called
/// side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    dnic: Option<[Digit; 4]>,
    national: [Digit; 6],
    /// The digipeaters between the called station and its switch.
    pub digis: Vec<station::Id>,
}

/// Why the fields after a switch's hop name no address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Not a DNIC field and a national field, nor a national field.
    #[error("the fields after the switch are not a DNIC and a national address")]
    NoAddress,
}

/// Whether `field` is a field of digits, which after a switch's own
/// hop makes a frame a user's call into the network.  Its SSID does not
/// matter here; one that is not zero is no address, and the call is
/// refused.
pub fn is_address_field(field: &station::Id) -> bool {
    field.callsign().as_bytes().iter().all(u8::is_ascii_digit)
}

/// The digits of `field`, when it is `N` of them with SSID zero.
fn digits_of<const N: usize>(field: &station::Id) -> Option<[Digit; N]> {
    if field.ssid() != station::Ssid::S0 {
        return None;
    }
    let call = field.callsign();
    let digits: Vec<Digit> = call
        .as_bytes()
        .iter()
        .map(|&c| Digit::of_ascii(c))
        .collect::<Option<_>>()?;
    digits.try_into().ok()
}

impl Access {
    /// The call named by `fields`, the path after the switch's own hop:
    /// a DNIC field and a national field, or a national field alone,
    /// then the called side's digipeaters.
    pub fn parse(fields: &[station::Id]) -> Result<Self, Error> {
        let (dnic, national, rest) = match fields {
            [first, second, rest @ ..] if digits_of::<4>(first).is_some() => {
                (digits_of::<4>(first), digits_of::<6>(second), rest)
            }
            [first, rest @ ..] => (None, digits_of::<6>(first), rest),
            [] => return Err(Error::NoAddress),
        };
        let national = national.ok_or(Error::NoAddress)?;
        Ok(Self {
            dnic,
            national,
            digis: rest.to_vec(),
        })
    }

    /// The address called, at a switch whose own address is `home`: a
    /// national field alone is in `home`'s network.
    pub fn address(&self, home: Address) -> Address {
        let dnic = self.dnic.unwrap_or_else(|| home.dnic_digits());
        Address::from_parts(dnic, self.national)
    }
}

/// The fields a user writes after a switch at `home` to call
/// `address`: its national field, after its DNIC field when that is
/// not `home`'s, as a switch inserts it for a caller from another
/// network (W2VY, Addressing).
pub fn fields(address: Address, home: Address) -> Vec<station::Id> {
    let digits = address.digits();
    let (dnic, national) = digits.split_at(4);
    let field = |digits: &str| station::Id::try_from(digits).expect("digits are a callsign");
    if address.dnic() == home.dnic() {
        vec![field(national)]
    } else {
        vec![field(dnic), field(national)]
    }
}

#[cfg(test)]
mod tests;
