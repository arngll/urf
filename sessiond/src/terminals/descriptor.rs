// SPDX-License-Identifier: ISC

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use urf::listen::Connection;

const NUMBER: usize = 8;
const TAG: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Listener = 1,
    Session = 2,
}

pub(super) struct Keys([u8; 32]);

impl Keys {
    pub(super) fn random() -> Self {
        Self(rand::random())
    }

    fn mac(&self, kind: Kind, owner: Connection, number: u64) -> Hmac<Sha256> {
        let mut mac =
            Hmac::<Sha256>::new_from_slice(&self.0).expect("HMAC takes a key of any length");
        mac.update(&[kind as u8]);
        mac.update(&u64::from(owner).to_be_bytes());
        mac.update(&number.to_be_bytes());
        mac
    }

    pub(super) fn issue(&self, kind: Kind, owner: Connection, number: u64) -> Vec<u8> {
        let tag = self.mac(kind, owner, number).finalize().into_bytes();
        [&number.to_be_bytes()[..], &tag[..TAG]].concat()
    }

    pub(super) fn read(&self, kind: Kind, owner: Connection, descriptor: &[u8]) -> Option<u64> {
        if descriptor.len() != NUMBER + TAG {
            return None;
        }
        let (number, tag) = descriptor.split_at(NUMBER);
        let number = u64::from_be_bytes(number.try_into().ok()?);
        self.mac(kind, owner, number).verify_truncated_left(tag).ok().map(|()| number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_descriptor_names_its_number_to_the_connection_it_was_issued_to() {
        let keys = Keys::random();
        let issued = keys.issue(Kind::Session, Connection::from(3), 41);
        assert_eq!(issued.len(), 24);
        assert_eq!(&issued[..8], &41u64.to_be_bytes());
        assert_eq!(keys.read(Kind::Session, Connection::from(3), &issued), Some(41));
    }

    #[test]
    fn a_descriptor_names_nothing_to_another_connection_kind_or_run() {
        let keys = Keys::random();
        let issued = keys.issue(Kind::Listener, Connection::from(3), 41);
        assert_eq!(keys.read(Kind::Listener, Connection::from(4), &issued), None);
        assert_eq!(keys.read(Kind::Session, Connection::from(3), &issued), None);
        assert_eq!(Keys::random().read(Kind::Listener, Connection::from(3), &issued), None);
    }

    #[test]
    fn a_descriptor_with_its_number_changed_or_cut_short_names_nothing() {
        let keys = Keys::random();
        let mut forged = keys.issue(Kind::Listener, Connection::from(3), 41);
        forged[7] = 42;
        assert_eq!(keys.read(Kind::Listener, Connection::from(3), &forged), None);
        let issued = keys.issue(Kind::Listener, Connection::from(3), 41);
        assert_eq!(keys.read(Kind::Listener, Connection::from(3), &issued[..23]), None);
    }
}
