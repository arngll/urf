// SPDX-License-Identifier: ISC

use urf::station;
use urf_mail::abtp::Key;
use userd_client::srp::{ClientSession, Proved};
use winnow::binary::be_u16;
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::take;

pub(crate) const HELLO: u8 = 0x01;
pub(crate) const CHALLENGE: u8 = 0x02;
pub(crate) const PROOF: u8 = 0x03;
pub(crate) const CONFIRMATION: u8 = 0x04;
pub(crate) const REFUSAL: u8 = 0x05;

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
    id: station::Id,
    session: ClientSession,
}

pub struct Proving {
    proved: Proved,
}

impl Caller {
    pub fn new(rng: &mut impl rand::CryptoRng, id: &station::Id, password: &str) -> Self {
        let session = ClientSession::new(rng, id.operator(), password.as_bytes());
        Self { id: *id, session }
    }

    pub fn hello(&self) -> Vec<u8> {
        let mut frame = vec![HELLO];
        frame.extend_from_slice(self.id.to_string().as_bytes());
        frame
    }

    pub fn on_challenge(self, frame: &[u8]) -> Result<(Vec<u8>, Proving), Error> {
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
        let a_pub = self.session.public_ephemeral().to_vec();
        let (proof, proved) = self
            .session
            .process_challenge(salt, b_pub)
            .map_err(|e| Error::Malformed(e.to_string()))?;
        let mut out = vec![PROOF];
        out.extend_from_slice(
            &u16::try_from(a_pub.len()).expect("an SRP ephemeral fits a u16 length").to_be_bytes(),
        );
        out.extend_from_slice(&a_pub);
        out.extend_from_slice(&proof);
        Ok((out, Proving { proved }))
    }
}

impl Proving {
    pub fn on_confirmation(&self, frame: &[u8]) -> Result<Key, Error> {
        let m2 = expect(frame, CONFIRMATION)?;
        self.proved.verify_server(m2).map_err(|_| Error::BadConfirmation)?;
        key_of(self.proved.session_key())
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
    use sha2_11::Digest;
    if premaster.is_empty() {
        return Err(Error::KeyLength(0));
    }
    let digest: [u8; 32] = sha2_11::Sha256::digest(premaster).into();
    Ok(Key::from(digest))
}

#[derive(Debug, PartialEq, Eq)]
pub struct Hello {
    id: station::Id,
}

pub fn hello(frame: &[u8]) -> Result<Hello, Error> {
    let (kind, rest) =
        frame.split_first().ok_or_else(|| Error::Malformed("an empty frame".into()))?;
    if *kind != HELLO {
        return Err(Error::Malformed(format!("expected a hello, got {kind:#04x}")));
    }
    let named = String::from_utf8_lossy(rest);
    let id = named
        .parse::<station::Id>()
        .map_err(|_| Error::Malformed(format!("hello names {named:?}, which is not a station")))?;
    Ok(Hello { id })
}

pub fn refusal(reason: &str) -> Vec<u8> {
    let mut frame = vec![REFUSAL];
    frame.extend_from_slice(reason.as_bytes());
    frame
}

impl Hello {
    pub fn id(&self) -> &station::Id {
        &self.id
    }

    pub fn challenge(self, salt: &[u8], b_pub: &[u8]) -> Vec<u8> {
        let mut frame =
            vec![CHALLENGE, u8::try_from(salt.len()).expect("an SRP salt fits a u8 length")];
        frame.extend_from_slice(salt);
        frame.extend_from_slice(b_pub);
        frame
    }
}

pub fn proof(frame: &[u8]) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let mut input = expect(frame, PROOF)?;
    let a_len = be_u16::<_, ContextError>
        .parse_next(&mut input)
        .map_err(|_| Error::Malformed("a proof without A".into()))?;
    let a_pub = take::<_, _, ContextError>(a_len)
        .parse_next(&mut input)
        .ok()
        .filter(|_| !input.is_empty())
        .ok_or_else(|| {
            Error::Malformed(format!(
                "a proof with a {a_len}-byte A needs more than {} bytes",
                frame.len()
            ))
        })?;
    Ok((a_pub.to_vec(), input.to_vec()))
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
    mod properties;

    use super::*;
    use userd_client::srp;
    use userd_client::srp::ServerSession;

    fn n7lem() -> station::Id {
        "N7LEM".parse().unwrap()
    }

    fn rng() -> rand::rngs::StdRng {
        use rand::SeedableRng;
        rand::rngs::StdRng::seed_from_u64(7)
    }

    fn registered(password: &str) -> srp::Registration {
        srp::register(&mut rng(), n7lem().operator(), password.as_bytes())
    }

    #[test]
    fn the_hello_names_the_caller() {
        let caller = Caller::new(&mut rng(), &n7lem(), "s3cret");
        assert_eq!(caller.hello(), b"\x01N7LEM");
        assert_eq!(hello(b"\x01N7LEM").unwrap().id(), &n7lem());
    }

    #[test]
    fn a_hello_that_is_not_a_station_is_malformed() {
        assert_eq!(
            hello(b"\x01not a call"),
            Err(Error::Malformed("hello names \"not a call\", which is not a station".into()))
        );
        assert_eq!(hello(b"\x02"), Err(Error::Malformed("expected a hello, got 0x02".into())));
        assert_eq!(hello(b""), Err(Error::Malformed("an empty frame".into())));
    }

    #[test]
    fn both_sides_derive_the_same_key_from_the_password() {
        let reg = registered("s3cret");
        let caller = Caller::new(&mut rng(), &n7lem(), "s3cret");
        let session = ServerSession::new(&mut rng(), &reg.verifier);

        let challenge =
            hello(&caller.hello()).unwrap().challenge(&reg.salt, session.public_ephemeral());
        assert_eq!(challenge[0], CHALLENGE);
        assert_eq!(challenge[1], 32);
        assert_eq!(&challenge[2..34], &reg.salt[..]);

        let (proof_frame, caller) = caller.on_challenge(&challenge).unwrap();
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
    fn a_caller_whose_id_has_an_ssid_proves_the_password_of_its_callsign() {
        let kz2x = "KZ2X".parse::<station::Callsign>().unwrap();
        let reg = srp::register(&mut rng(), &kz2x, b"s3cret");
        let id = "KZ2X-7".parse::<station::Id>().unwrap();
        let caller = Caller::new(&mut rng(), &id, "s3cret");
        assert_eq!(caller.hello(), b"\x01KZ2X-7");
        let session = ServerSession::new(&mut rng(), &reg.verifier);

        let challenge =
            hello(&caller.hello()).unwrap().challenge(&reg.salt, session.public_ephemeral());
        let (proof_frame, caller) = caller.on_challenge(&challenge).unwrap();
        let (a_pub, m1) = proof(&proof_frame).unwrap();
        let verified = session.verify(&a_pub, &m1).unwrap();
        let answerer_key = key(&verified.session_key).unwrap();

        let caller_key = caller.on_confirmation(&confirmation(&verified.server_proof)).unwrap();
        assert_eq!(caller_key, answerer_key);
    }

    #[test]
    fn a_wrong_password_is_a_bad_proof_and_the_caller_hears_the_refusal() {
        let reg = registered("s3cret");
        let caller = Caller::new(&mut rng(), &n7lem(), "wrong");
        let session = ServerSession::new(&mut rng(), &reg.verifier);
        let challenge =
            hello(&caller.hello()).unwrap().challenge(&reg.salt, session.public_ephemeral());
        let (proof_frame, caller) = caller.on_challenge(&challenge).unwrap();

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
        let caller = Caller::new(&mut rng(), &n7lem(), "s3cret");
        let session = ServerSession::new(&mut rng(), &reg.verifier);
        let challenge =
            hello(&caller.hello()).unwrap().challenge(&reg.salt, session.public_ephemeral());
        let (_, caller) = caller.on_challenge(&challenge).unwrap();

        let mut forged = vec![CONFIRMATION];
        forged.extend_from_slice(&[0u8; 32]);
        assert_eq!(caller.on_confirmation(&forged), Err(Error::BadConfirmation));
    }

    #[test]
    fn a_refusal_in_place_of_a_challenge_reaches_the_caller() {
        let caller = Caller::new(&mut rng(), &n7lem(), "s3cret");
        assert_eq!(
            caller.on_challenge(&refusal("not a partner")).err(),
            Some(Error::Refused("not a partner".into()))
        );
    }

    #[test]
    fn a_refusal_that_is_not_utf_8_is_the_octets_that_were_sent() {
        let caller = Caller::new(&mut rng(), &n7lem(), "s3cret");
        let refused = caller.on_challenge(b"\x05ferm\xE9").err().unwrap();
        assert_eq!(refused, Error::Refused(b"ferm\xE9".into()));
        assert_eq!(refused.to_string(), r#"refused: "ferm\xe9""#);
    }

    #[test]
    fn short_frames_are_malformed() {
        let caller = Caller::new(&mut rng(), &n7lem(), "s3cret");
        assert_eq!(
            caller.on_challenge(&[CHALLENGE, 32, 1, 2]).err(),
            Some(Error::Malformed(
                "a challenge with a 32-byte salt needs more than 4 bytes".into()
            ))
        );
        assert_eq!(
            proof(&[PROOF, 0, 4, 1]),
            Err(Error::Malformed("a proof with a 4-byte A needs more than 4 bytes".into()))
        );
    }
}
