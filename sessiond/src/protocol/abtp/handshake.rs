// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

use crate::types::abtp::Key;
use crate::types::crypto::srp::ClientSession;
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
    #[error("no session key: the premaster secret is {0} bytes")]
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
        let rest = expect(frame, CHALLENGE)?;
        let (&salt_len, rest) = rest
            .split_first()
            .ok_or_else(|| Error::Malformed("a challenge without a salt".into()))?;
        let salt_len = usize::from(salt_len);
        if rest.len() <= salt_len {
            return Err(Error::Malformed(format!(
                "a challenge with a {salt_len}-byte salt needs more than {} bytes",
                frame.len()
            )));
        }
        let (salt, b_pub) = rest.split_at(salt_len);
        let proof = self
            .session
            .try_process_challenge(salt, b_pub)
            .map_err(|e| Error::Malformed(e.to_string()))?;
        let a_pub = self.session.public_ephemeral();
        let mut out = vec![PROOF];
        out.extend_from_slice(&(a_pub.len() as u16).to_be_bytes());
        out.extend_from_slice(a_pub);
        out.extend_from_slice(&proof);
        Ok(out)
    }

    pub fn on_confirmation(&self, frame: &[u8]) -> Result<Key, Error> {
        let m2 = expect(frame, CONFIRMATION)?;
        self.session.verify_server(m2).map_err(|_| Error::BadConfirmation)?;
        key_of(self.session.session_key().ok_or(Error::BadConfirmation)?)
    }
}

fn expect(frame: &[u8], kind: u8) -> Result<&[u8], Error> {
    match frame.split_first() {
        None => Err(Error::Malformed("an empty frame".into())),
        Some((&REFUSAL, reason)) => {
            Err(Error::Refused(String::from_utf8_lossy(reason).into_owned()))
        }
        Some((&got, rest)) if got == kind => Ok(rest),
        Some((&got, _)) => Err(Error::Malformed(format!("expected {kind:#04x}, got {got:#04x}"))),
    }
}

fn key_of(premaster: &[u8]) -> Result<Key, Error> {
    use sha2::Digest;
    if premaster.is_empty() {
        return Err(Error::KeyLength(0));
    }
    let digest: [u8; 32] = sha2::Sha256::digest(premaster).into();
    Ok(Key::from(digest))
}

#[derive(Debug, PartialEq, Eq)]
pub struct Hello {
    callsign: station::Id,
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

    pub fn challenge(self, salt: &[u8], b_pub: &[u8]) -> Vec<u8> {
        let mut frame = vec![CHALLENGE, salt.len() as u8];
        frame.extend_from_slice(salt);
        frame.extend_from_slice(b_pub);
        frame
    }
}

pub fn proof(frame: &[u8]) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let rest = expect(frame, PROOF)?;
    if rest.len() < 2 {
        return Err(Error::Malformed("a proof without A".into()));
    }
    let a_len = usize::from(u16::from_be_bytes([rest[0], rest[1]]));
    let rest = &rest[2..];
    if rest.len() <= a_len {
        return Err(Error::Malformed(format!(
            "a proof with a {a_len}-byte A needs more than {} bytes",
            frame.len()
        )));
    }
    let (a_pub, m1) = rest.split_at(a_len);
    Ok((a_pub.to_vec(), m1.to_vec()))
}

pub fn confirmation(server_proof: &[u8]) -> Vec<u8> {
    let mut frame = vec![CONFIRMATION];
    frame.extend_from_slice(server_proof);
    frame
}

pub fn key(session_key: &[u8]) -> Result<Key, Error> {
    key_of(session_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::crypto::srp;
    use crate::types::crypto::srp::ServerSession;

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
    fn both_sides_derive_the_same_key_from_the_password() {
        let reg = registered("s3cret");
        let mut caller = Caller::new(&n7lem(), "s3cret");
        let session = ServerSession::new(&reg.salt, &reg.verifier);

        let challenge =
            hello(&caller.hello()).unwrap().challenge(&reg.salt, session.public_ephemeral());
        assert_eq!(challenge[0], CHALLENGE);
        assert_eq!(challenge[1], 32);
        assert_eq!(&challenge[2..34], &[0xAB; 32]);

        let proof_frame = caller.on_challenge(&challenge).unwrap();
        assert_eq!(proof_frame[0], PROOF);
        let (a_pub, m1) = proof(&proof_frame).unwrap();
        let verified = session.verify(&a_pub, &m1).unwrap();
        let confirmation = confirmation(&verified.server_proof);
        assert_eq!(confirmation[0], CONFIRMATION);
        assert_eq!(confirmation.len(), 33);
        let answerer_key = key(&verified.session_key).unwrap();

        let caller_key = caller.on_confirmation(&confirmation).unwrap();
        assert_eq!(caller_key, answerer_key);
    }

    #[test]
    fn a_wrong_password_is_a_bad_proof_and_the_caller_hears_the_refusal() {
        let reg = registered("s3cret");
        let mut caller = Caller::new(&n7lem(), "wrong");
        let session = ServerSession::new(&reg.salt, &reg.verifier);
        let challenge =
            hello(&caller.hello()).unwrap().challenge(&reg.salt, session.public_ephemeral());
        let proof_frame = caller.on_challenge(&challenge).unwrap();

        let (a_pub, m1) = proof(&proof_frame).unwrap();
        assert!(session.verify(&a_pub, &m1).is_err());
        assert_eq!(
            caller.on_confirmation(&refusal("the caller's proof is wrong")),
            Err(Error::Refused("the caller's proof is wrong".into()))
        );
    }

    #[test]
    fn a_forged_confirmation_is_refused_by_the_caller() {
        let reg = registered("s3cret");
        let mut caller = Caller::new(&n7lem(), "s3cret");
        let session = ServerSession::new(&reg.salt, &reg.verifier);
        let challenge =
            hello(&caller.hello()).unwrap().challenge(&reg.salt, session.public_ephemeral());
        caller.on_challenge(&challenge).unwrap();

        let mut forged = vec![CONFIRMATION];
        forged.extend_from_slice(&[0u8; 32]);
        assert_eq!(caller.on_confirmation(&forged), Err(Error::BadConfirmation));
    }

    #[test]
    fn a_refusal_in_place_of_a_challenge_reaches_the_caller() {
        let mut caller = Caller::new(&n7lem(), "s3cret");
        assert_eq!(
            caller.on_challenge(&refusal("not a partner")),
            Err(Error::Refused("not a partner".into()))
        );
    }

    #[test]
    fn short_frames_are_malformed() {
        let mut caller = Caller::new(&n7lem(), "s3cret");
        assert_eq!(
            caller.on_challenge(&[CHALLENGE, 32, 1, 2]),
            Err(Error::Malformed("a challenge with a 32-byte salt needs more than 4 bytes".into()))
        );
        assert_eq!(
            proof(&[PROOF, 0, 4, 1]),
            Err(Error::Malformed("a proof with a 4-byte A needs more than 4 bytes".into()))
        );
    }
}
