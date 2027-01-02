// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;
use rand::SeedableRng;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn handshake_round_trip(
        name in "[A-Z][0-9][A-Z]{1,3}", ssid in 0u8..16,
        password in "[!-~]{1,32}", seed in any::<[u8; 32]>(),
        input in prop::collection::vec(any::<u8>(), 0..128),
    ) {
        let id = format!("{name}-{ssid}").parse::<station::Id>().unwrap();
        let mut rng = rand::rngs::StdRng::from_seed(seed);
        let reg = srp::register(&mut rng, id.operator(), password.as_bytes());
        let caller = Caller::new(&mut rng, &id, &password);
        let session = ServerSession::new(&mut rng, &reg.verifier);
        let greeting = hello(&caller.hello()).unwrap();
        prop_assert_eq!(greeting.id(), &id);
        let challenge = greeting.challenge(&reg.salt, session.public_ephemeral());
        let (frame, caller) = caller.on_challenge(&challenge).unwrap();
        let (a_pub, m1) = proof(&frame).unwrap();
        let verified = session.verify(&a_pub, &m1).unwrap();
        let expected = key(&verified.session_key).unwrap();
        prop_assert_eq!(caller.on_confirmation(&confirmation(&verified.server_proof)), Ok(expected));
        let _ = caller.on_confirmation(&input);
    }

    #[test]
    fn hello_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = hello(&input);
    }

    #[test]
    fn proof_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = proof(&input);
        let mut tagged = vec![PROOF];
        tagged.extend_from_slice(&input);
        let _ = proof(&tagged);
    }

    #[test]
    fn challenge_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..512), seed in any::<[u8; 32]>()) {
        let mut rng = rand::rngs::StdRng::from_seed(seed);
        let _ = Caller::new(&mut rng, &n7lem(), "test").on_challenge(&input);
        let mut tagged = vec![CHALLENGE];
        tagged.extend_from_slice(&input);
        let _ = Caller::new(&mut rng, &n7lem(), "test").on_challenge(&tagged);
    }

    #[test]
    fn refusal_round_trip(reason in any::<String>()) {
        let frame = refusal(&reason);
        prop_assert_eq!(expect(&frame, CHALLENGE), Err(Error::Refused(reason.into())));
    }

    #[test]
    fn a_refusal_gives_the_octets_that_were_sent(reason in prop::collection::vec(any::<u8>(), 0..128)) {
        let frame = [&[REFUSAL], &reason[..]].concat();
        prop_assert_eq!(expect(&frame, CHALLENGE), Err(Error::Refused(reason.into())));
    }

    #[test]
    fn refusal_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = expect(&input, CHALLENGE);
        let _ = expect(&input, CONFIRMATION);
    }
}
