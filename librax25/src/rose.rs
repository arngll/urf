// SPDX-License-Identifier: ISC

use std::fmt;

#[cfg(test)]
mod tests;

const DIGITS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub(crate) struct Address(pub(crate) [u8; 5]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotAnAddress;

impl Address {
    pub(crate) const LONGEST_TEXT: usize = DIGITS;

    pub(crate) fn parse(text: &[u8]) -> Result<Self, NotAnAddress> {
        let digits: Vec<u8> = text.iter().copied().filter(|&octet| octet != b'-').collect();
        if digits.len() != DIGITS || !digits.iter().all(u8::is_ascii_digit) {
            return Err(NotAnAddress);
        }
        let mut octets = [0; 5];
        for (octet, [high, low]) in octets.iter_mut().zip(digits.as_chunks().0) {
            *octet = (high - b'0') << 4 | (low - b'0');
        }
        Ok(Self(octets))
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|octet| write!(f, "{octet:02X}"))
    }
}

impl fmt::Display for NotAnAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a ROSE address is {DIGITS} decimal digits")
    }
}
