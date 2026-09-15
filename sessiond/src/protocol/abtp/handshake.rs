// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

use crate::types::abtp::Key;
use crate::types::crypto::srp::{ClientSession, ServerSession};
use crate::types::station;

pub const HELLO: u8 = 0x01;
pub const CHALLENGE: u8 = 0x02;
pub const PROOF: u8 = 0x03;
pub const CONFIRMATION: u8 = 0x04;
pub const REFUSAL: u8 = 0x05;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("malformed handshake frame: {0}")]
    Malformed(String),
    #[error("refused: {0}")]
    Refused(String),
    #[error("the caller's proof is wrong")]
    BadProof,
    #[error("the answerer's proof is wrong")]
    BadConfirmation,
    #[error("the session key is {0} bytes, not 32")]
    KeyLength(usize),
}

pub struct Caller {
    callsign: station::Id,
    session: ClientSession,
}

impl Caller {
    pub fn new(callsign: &station::Id, password: &str) -> Self {
        let session = ClientSession::new(callsign.to_string().as_bytes(), password.as_bytes());
        Self { callsign: callsign.clone(), session }
    }

    pub fn hello(&self) -> Vec<u8> {
        let mut frame = vec![HELLO];
        frame.extend_from_slice(self.callsign.to_string().as_bytes());
        frame
    }

    pub fn on_challenge(&mut self, frame: &[u8]) -> Result<Vec<u8>, Error> {
        let _ = (frame, &mut self.session);
        Err(Error::Malformed("unimplemented".into()))
    }

    pub fn on_confirmation(&self, frame: &[u8]) -> Result<Key, Error> {
        let _ = frame;
        Err(Error::Malformed("unimplemented".into()))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Hello {
    callsign: station::Id,
}

pub struct Challenged {
    session: ServerSession,
}

pub fn hello(frame: &[u8]) -> Result<Hello, Error> {
    let (kind, rest) =
        frame.split_first().ok_or_else(|| Error::Malformed("an empty frame".into()))?;
    if *kind != HELLO {
        return Err(Error::Malformed(format!("expected a hello, got {kind:#04x}")));
    }
    let named = String::from_utf8_lossy(rest);
    let callsign = station::Id::parse(&named)
        .map_err(|_| Error::Malformed(format!("hello names {named:?}, which is not a callsign")))?;
    Ok(Hello { callsign })
}

pub fn refusal(reason: &str) -> Vec<u8> {
    let mut frame = vec![REFUSAL];
    frame.extend_from_slice(reason.as_bytes());
    frame
}

impl Hello {
    pub fn callsign(&self) -> &station::Id {
        &self.callsign
    }

    pub fn challenge(self, salt: &[u8], verifier: &[u8]) -> (Challenged, Vec<u8>) {
        let session = ServerSession::new(salt, verifier);
        let mut frame = vec![CHALLENGE, salt.len() as u8];
        frame.extend_from_slice(salt);
        frame.extend_from_slice(session.public_ephemeral());
        (Challenged { session }, frame)
    }
}

impl Challenged {
    pub fn on_proof(self, frame: &[u8]) -> Result<(Vec<u8>, Key), Error> {
        let _ = (frame, self.session);
        Err(Error::Malformed("unimplemented".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::crypto::srp;

    fn n7lem() -> station::Id {
        station::Id::parse("N7LEM").unwrap()
    }

    fn registered(password: &str) -> srp::Registration {
        srp::register_with_salt(b"N7LEM", password.as_bytes(), &[0xAB; 32])
    }

    #[test]
    fn the_hello_names_the_caller() {
        let caller = Caller::new(&n7lem(), "s3cret");
        assert_eq!(caller.hello(), b"\x01N7LEM");
        assert_eq!(hello(b"\x01N7LEM").unwrap().callsign(), &n7lem());
    }

    #[test]
    fn a_hello_that_is_not_a_callsign_is_malformed() {
        assert_eq!(
            hello(b"\x01not a call"),
            Err(Error::Malformed("hello names \"not a call\", which is not a callsign".into()))
        );
        assert_eq!(hello(b"\x02"), Err(Error::Malformed("expected a hello, got 0x02".into())));
        assert_eq!(hello(b""), Err(Error::Malformed("an empty frame".into())));
    }

    #[test]
    #[ignore]
    fn both_sides_derive_the_same_key_from_the_password() {
        let reg = registered("s3cret");
        let mut caller = Caller::new(&n7lem(), "s3cret");

        let (challenged, challenge) =
            hello(&caller.hello()).unwrap().challenge(&reg.salt, &reg.verifier);
        assert_eq!(challenge[0], CHALLENGE);
        assert_eq!(challenge[1], 32);
        assert_eq!(&challenge[2..34], &[0xAB; 32]);

        let proof = caller.on_challenge(&challenge).unwrap();
        assert_eq!(proof[0], PROOF);
        let (confirmation, answerer_key) = challenged.on_proof(&proof).unwrap();
        assert_eq!(confirmation[0], CONFIRMATION);
        assert_eq!(confirmation.len(), 33);

        let caller_key = caller.on_confirmation(&confirmation).unwrap();
        assert_eq!(caller_key, answerer_key);
    }

    #[test]
    #[ignore]
    fn a_wrong_password_is_a_bad_proof_and_the_caller_hears_the_refusal() {
        let reg = registered("s3cret");
        let mut caller = Caller::new(&n7lem(), "wrong");
        let (challenged, challenge) =
            hello(&caller.hello()).unwrap().challenge(&reg.salt, &reg.verifier);
        let proof = caller.on_challenge(&challenge).unwrap();

        assert_eq!(challenged.on_proof(&proof), Err(Error::BadProof));
        assert_eq!(
            caller.on_confirmation(&refusal("the caller's proof is wrong")),
            Err(Error::Refused("the caller's proof is wrong".into()))
        );
    }

    #[test]
    #[ignore]
    fn a_forged_confirmation_is_refused_by_the_caller() {
        let reg = registered("s3cret");
        let mut caller = Caller::new(&n7lem(), "s3cret");
        let (_, challenge) = hello(&caller.hello()).unwrap().challenge(&reg.salt, &reg.verifier);
        caller.on_challenge(&challenge).unwrap();

        let mut forged = vec![CONFIRMATION];
        forged.extend_from_slice(&[0u8; 32]);
        assert_eq!(caller.on_confirmation(&forged), Err(Error::BadConfirmation));
    }

    #[test]
    #[ignore]
    fn a_refusal_in_place_of_a_challenge_reaches_the_caller() {
        let mut caller = Caller::new(&n7lem(), "s3cret");
        assert_eq!(
            caller.on_challenge(&refusal("not a partner")),
            Err(Error::Refused("not a partner".into()))
        );
    }

    #[test]
    #[ignore]
    fn short_frames_are_malformed() {
        let reg = registered("s3cret");
        let mut caller = Caller::new(&n7lem(), "s3cret");
        assert_eq!(
            caller.on_challenge(&[CHALLENGE, 32, 1, 2]),
            Err(Error::Malformed("a challenge with a 32-byte salt needs more than 4 bytes".into()))
        );
        let (challenged, _) = hello(&caller.hello()).unwrap().challenge(&reg.salt, &reg.verifier);
        assert_eq!(
            challenged.on_proof(&[PROOF, 0, 4, 1]),
            Err(Error::Malformed("a proof with a 4-byte A needs more than 4 bytes".into()))
        );
    }
}
