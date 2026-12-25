// SPDX-License-Identifier: ISC

use data_encoding::BASE32;
use hmac::{Hmac, KeyInit, Mac};
use jiff::{SignedDuration, Timestamp};
use rand::CryptoRng;
use sha1::Sha1;
use urf::station;
use userd_client::auth::Code;

#[cfg(test)]
mod tests;

pub(crate) const SECRET_BYTES: usize = 20;
const MAC_BYTES: usize = 20;
const STEP_SECONDS: i64 = 30;
const FIRST_REFUSAL_SECONDS: i64 = 30;
const LONGEST_REFUSAL_SECONDS: i64 = 60 * 60;

#[derive(Clone, PartialEq, Eq)]
pub struct Secret([u8; SECRET_BYTES]);

impl From<[u8; SECRET_BYTES]> for Secret {
    fn from(bytes: [u8; SECRET_BYTES]) -> Self {
        Self(bytes)
    }
}

impl Secret {
    pub fn random(rng: &mut impl CryptoRng) -> Self {
        let mut bytes = [0; SECRET_BYTES];
        rng.fill_bytes(&mut bytes);
        Self(bytes)
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn base32(&self) -> String {
        BASE32.encode(&self.0)
    }

    pub fn uri(&self, station: &station::Id, operator: &station::Callsign) -> String {
        let secret = self.base32();
        format!("otpauth://totp/{station}:{operator}?secret={secret}&issuer={station}")
    }

    fn code(&self, Step(step): Step) -> Code {
        let mut mac =
            Hmac::<Sha1>::new_from_slice(&self.0).expect("HMAC key length is always valid");
        mac.update(&step.to_be_bytes());
        let mac: [u8; MAC_BYTES] = mac.finalize().into_bytes().into();
        let offset = usize::from(mac[MAC_BYTES - 1] & 0x0f);
        let word = [mac[offset], mac[offset + 1], mac[offset + 2], mac[offset + 3]];
        Code::of(u32::from_be_bytes(word) & 0x7fff_ffff)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Step(pub(super) i64);

impl Step {
    fn at(now: Timestamp) -> Self {
        Self(now.as_second().div_euclid(STEP_SECONDS))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Accepted(Step),
    UsedUp,
    Wrong,
    Refused(Timestamp),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Kept {
    pub(super) last: Option<Step>,
    pub(super) wrong: u32,
    pub(super) refused_until: Option<Timestamp>,
}

impl Kept {
    pub(super) fn after(self, outcome: Outcome, now: Timestamp) -> Self {
        match outcome {
            Outcome::Accepted(step) => Self { last: Some(step), ..Self::default() },
            Outcome::UsedUp | Outcome::Wrong => Self {
                last: self.last,
                wrong: self.wrong.saturating_add(1),
                refused_until: Some(now + refusal(self.wrong)),
            },
            Outcome::Refused(_) => self,
        }
    }
}

fn refusal(wrong_before: u32) -> SignedDuration {
    let doubled = FIRST_REFUSAL_SECONDS.saturating_mul(2i64.saturating_pow(wrong_before));
    SignedDuration::from_secs(doubled.min(LONGEST_REFUSAL_SECONDS))
}

pub(crate) fn check(secret: &Secret, now: Timestamp, code: Code, kept: Kept) -> Outcome {
    if let Some(until) = kept.refused_until
        && now < until
    {
        return Outcome::Refused(until);
    }
    let Step(current) = Step::at(now);
    let latest_first = [Step(current + 1), Step(current), Step(current - 1)];
    match latest_first.into_iter().find(|&step| secret.code(step) == code) {
        None => Outcome::Wrong,
        Some(step) if kept.last.is_some_and(|last| step <= last) => Outcome::UsedUp,
        Some(step) => Outcome::Accepted(step),
    }
}
