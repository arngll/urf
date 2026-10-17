// SPDX-License-Identifier: ISC

use hmac::{Hmac, KeyInit, Mac};
use sha2_11::Sha256;

use super::{Number, Refused};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Instance(pub(crate) [u8; 16]);

impl Instance {
    pub(crate) fn random() -> Result<Self, getrandom::Error> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes)?;
        Ok(Self(bytes))
    }
}

#[derive(Clone)]
pub(crate) struct Key(pub(crate) [u8; 64]);

impl Key {
    pub(crate) fn random() -> Result<Self, getrandom::Error> {
        let mut bytes = [0; 64];
        getrandom::fill(&mut bytes)?;
        Ok(Self(bytes))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    Client = 1,
    Circuit = 2,
    Listener = 3,
    Bind = 4,
}

const BODY: usize = 16 + 1 + 8 + 8;
const TAG: usize = 16;
const LEN: usize = BODY + TAG;

pub(super) struct Read {
    pub(super) number: Number,
    pub(super) owner: Number,
}

pub(super) struct Minter {
    instance: Instance,
    key: Key,
}

impl Minter {
    pub(super) fn new(instance: Instance, key: Key) -> Self {
        Self { instance, key }
    }

    fn mac(&self, body: &[u8]) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new(&self.key.0.into());
        mac.update(body);
        mac
    }

    pub(super) fn mint(&self, kind: Kind, number: Number, owner: Number) -> Vec<u8> {
        let mut descriptor = Vec::with_capacity(LEN);
        descriptor.extend_from_slice(&self.instance.0);
        descriptor.push(kind as u8);
        descriptor.extend_from_slice(&number.0.to_be_bytes());
        descriptor.extend_from_slice(&owner.0.to_be_bytes());
        let tag = self.mac(&descriptor).finalize().into_bytes();
        descriptor.extend_from_slice(&tag[..TAG]);
        descriptor
    }

    pub(super) fn read(&self, kind: Kind, descriptor: &[u8]) -> Result<Read, Refused> {
        let Some((body, tag)) = (descriptor.len() == LEN).then(|| descriptor.split_at(BODY)) else {
            return Err(Refused::UnknownDescriptor);
        };
        if body[..16] != self.instance.0 {
            return Err(Refused::StaleInstance);
        }
        if body[16] != kind as u8 || self.mac(body).verify_truncated_left(tag).is_err() {
            return Err(Refused::UnknownDescriptor);
        }
        let number =
            |at: usize| Number(u64::from_be_bytes(body[at..at + 8].try_into().unwrap_or_default()));
        Ok(Read { number: number(17), owner: number(25) })
    }
}
