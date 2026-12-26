// SPDX-License-Identifier: ISC

use std::sync::OnceLock;

use rand::SeedableRng;
use rand::rngs::StdRng;

use super::Local;
use crate::identity::{add_sysop, store};
use crate::test_util::password_hash;
use urf::station;
use userd_client::srp;

fn sysop() -> station::Callsign {
    station::Callsign::of("KZ2X").expect("a callsign")
}

fn store() -> store::Handle {
    static STORE: OnceLock<store::Handle> = OnceLock::new();
    STORE
        .get_or_init(|| {
            let store = store::Handle::in_memory();
            add_sysop(&store, &mut StdRng::seed_from_u64(5), &password_hash(), &sysop(), "hunter2")
                .expect("a sysop");
            store
        })
        .clone()
}

fn roomy<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> loom::thread::JoinHandle<T> {
    loom::thread::Builder::new().stack_size(1 << 22).spawn(f).expect("a thread")
}

fn model(f: impl Fn() + Send + Sync + 'static) {
    let f = std::sync::Arc::new(f);
    loom::model(move || {
        let f = std::sync::Arc::clone(&f);
        roomy(move || f()).join().expect("the model");
    });
}

#[test]
fn a_challenge_answered_twice_at_once_is_proven_once() {
    model(|| {
        let local = Local::with_rng(store(), StdRng::seed_from_u64(1));
        let challenge = local.srp_challenge(&sysop()).expect("a store").expect("a verifier");
        let client = srp::ClientSession::new(&mut StdRng::seed_from_u64(2), &sysop(), b"hunter2");
        let a_pub = client.public_ephemeral().to_vec();
        let (m1, _) = client.process_challenge(&challenge.salt, &challenge.b_pub).expect("a proof");
        let other = {
            let local = local.clone();
            let a_pub = a_pub.clone();
            let m1 = m1.clone();
            roomy(move || local.srp_prove(challenge.token, &a_pub, &m1).expect("a store").is_some())
        };
        let mine = local.srp_prove(challenge.token, &a_pub, &m1).expect("a store").is_some();
        let theirs = other.join().expect("the other thread");
        assert_eq!(u8::from(mine) + u8::from(theirs), 1);
    });
}

#[test]
fn two_challenges_at_once_are_told_apart() {
    model(|| {
        let local = Local::with_rng(store(), StdRng::seed_from_u64(1));
        let other = {
            let local = local.clone();
            roomy(move || {
                local.srp_challenge(&sysop()).expect("a store").expect("a verifier").token
            })
        };
        let mine = local.srp_challenge(&sysop()).expect("a store").expect("a verifier").token;
        let theirs = other.join().expect("the other thread");
        assert_ne!(mine, theirs);
        assert_eq!(local.pending().len(), 2);
    });
}
