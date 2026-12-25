// SPDX-License-Identifier: ISC

use bytes::Bytes;
use hmac::{Hmac, KeyInit, Mac};
use sha2_11::Sha256;
use urf::arngll::wire::Arngll;
use urf::packet::calls::{Ax25, Circuit, Dialed, Endpoint, Netrom, Ringing, Rose};
use urf::station::wire::{Client, Instance};

use super::{Number, Refused};

#[derive(Clone)]
pub(crate) struct Key([u8; 64]);

impl Key {
    pub(crate) fn random() -> Result<Self, getrandom::Error> {
        let mut bytes = [0; 64];
        getrandom::fill(&mut bytes)?;
        Ok(Self(bytes))
    }

    #[cfg(test)]
    pub(super) const fn fixed(byte: u8) -> Self {
        Self([byte; 64])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    Client = 1,
    Endpoint = 2,
    Dialed = 3,
    Ringing = 4,
    Circuit = 5,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Speaks {
    Nothing = 0,
    Ax25 = 1,
    Netrom = 2,
    Rose = 3,
    Arngll = 4,
}

pub(crate) trait Spoken {
    const SPEAKS: Speaks;
}

impl Spoken for Ax25 {
    const SPEAKS: Speaks = Speaks::Ax25;
}

impl Spoken for Netrom {
    const SPEAKS: Speaks = Speaks::Netrom;
}

impl Spoken for Rose {
    const SPEAKS: Speaks = Speaks::Rose;
}

impl Spoken for Arngll {
    const SPEAKS: Speaks = Speaks::Arngll;
}

pub(crate) trait Descriptor: AsRef<[u8]> {
    const KIND: Kind;
    const SPEAKS: Speaks;

    fn made(bytes: Bytes) -> Self;
}

macro_rules! descriptors {
    ($($name:ident),+) => {$(
        impl<P: Spoken> Descriptor for $name<P> {
            const KIND: Kind = Kind::$name;
            const SPEAKS: Speaks = P::SPEAKS;

            fn made(bytes: Bytes) -> Self {
                Self::new(bytes)
            }
        }
    )+};
}

descriptors!(Endpoint, Dialed, Ringing, Circuit);

const INSTANCE: usize = 16;
const BODY: usize = INSTANCE + 1 + 1 + 8 + 8;
const TAG: usize = 16;
pub(super) const LENGTH: usize = BODY + TAG;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Names {
    pub(crate) number: Number,
    pub(crate) owner: Number,
}

pub(crate) struct Minter {
    instance: Instance,
    key: Key,
}

impl Minter {
    pub(crate) fn random() -> Result<Self, getrandom::Error> {
        let mut instance = [0; INSTANCE];
        getrandom::fill(&mut instance)?;
        Ok(Self::new(Instance(instance), Key::random()?))
    }

    pub(crate) fn new(instance: Instance, key: Key) -> Self {
        Self { instance, key }
    }

    pub(crate) fn instance(&self) -> Instance {
        self.instance
    }

    fn mac(&self, body: &[u8]) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new(&self.key.0.into());
        mac.update(body);
        mac
    }

    fn mint(&self, kind: Kind, speaks: Speaks, names: Names) -> [u8; LENGTH] {
        let mut descriptor = [0; LENGTH];
        let (body, tag) = descriptor.split_at_mut(BODY);
        let (instance, named) = body.split_at_mut(INSTANCE);
        instance.copy_from_slice(&self.instance.0);
        let (kinds, numbers) = named.split_at_mut(2);
        kinds.copy_from_slice(&[kind as u8, speaks as u8]);
        let (number, owner) = numbers.split_at_mut(8);
        number.copy_from_slice(&names.number.0.to_be_bytes());
        owner.copy_from_slice(&names.owner.0.to_be_bytes());
        tag.copy_from_slice(&self.mac(body).finalize().into_bytes()[..TAG]);
        descriptor
    }

    fn read(&self, kind: Kind, speaks: Speaks, descriptor: &[u8]) -> Result<Names, Refused> {
        let instance = descriptor.first_chunk().ok_or(Refused::UnknownDescriptor)?;
        if *instance != self.instance.0 {
            return Err(Refused::StaleInstance);
        }
        let descriptor: &[u8; LENGTH] =
            descriptor.try_into().map_err(|_| Refused::UnknownDescriptor)?;
        let (body, tag) = descriptor.split_at(BODY);
        let (_, named) = body.split_at(INSTANCE);
        self.mac(body).verify_truncated_left(tag).map_err(|_| Refused::UnknownDescriptor)?;
        let (kinds, numbers) = named.split_at(2);
        if kinds != [kind as u8, speaks as u8] {
            return Err(Refused::UnknownDescriptor);
        }
        let (number, owner) = numbers.split_at(8);
        Ok(Names { number: big_endian(number), owner: big_endian(owner) })
    }

    pub(crate) fn name<D: Descriptor>(&self, names: Names) -> D {
        D::made(Bytes::copy_from_slice(&self.mint(D::KIND, D::SPEAKS, names)))
    }

    pub(crate) fn named<D: Descriptor>(&self, descriptor: &D) -> Result<Names, Refused> {
        self.read(D::KIND, D::SPEAKS, descriptor.as_ref())
    }

    pub(crate) fn client(&self, client: Number) -> Client {
        let names = Names { number: client, owner: client };
        Client::made(self.mint(Kind::Client, Speaks::Nothing, names))
    }

    pub(crate) fn client_named(&self, client: &Client) -> Result<Number, Refused> {
        self.read(Kind::Client, Speaks::Nothing, client.as_ref()).map(|names| names.number)
    }
}

fn big_endian(bytes: &[u8]) -> Number {
    Number(bytes.iter().fold(0, |n, byte| n << 8 | u64::from(*byte)))
}

#[cfg(test)]
mod tests;
