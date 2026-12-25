// SPDX-License-Identifier: ISC

use std::sync::Arc;

use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::Cookie;
use rand::SeedableRng;
use rand::rngs::StdRng;
use urf::station;

use super::{SESSION_COOKIE, check_session};
use crate::sync::Mutex;
use crate::webmail::session::SessionStore;
use userd_client::auth::{Login, Role, Roles};

fn who(call: &str) -> station::Callsign {
    station::Callsign::of(call).expect("a callsign")
}

fn store() -> Arc<Mutex<SessionStore>> {
    Arc::new(Mutex::new(SessionStore::new(StdRng::seed_from_u64(1))))
}

fn jar(key: &str) -> CookieJar {
    CookieJar::new().add(Cookie::new(SESSION_COOKIE, key.to_owned()))
}

fn log_in(sessions: &Mutex<SessionStore>, call: &str, login: Login) -> String {
    sessions.lock().expect("an unpoisoned lock").create(&who(call), login)
}

fn roomy<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> loom::thread::JoinHandle<T> {
    loom::thread::Builder::new().stack_size(1 << 22).spawn(f).expect("a thread")
}

fn model(f: impl Fn() + Send + Sync + 'static) {
    let f = Arc::new(f);
    loom::model(move || {
        let f = Arc::clone(&f);
        roomy(move || f()).join().expect("the model");
    });
}

#[test]
fn two_logins_at_once_get_sessions_of_their_own() {
    model(|| {
        let sessions = store();
        let other = {
            let sessions = Arc::clone(&sessions);
            roomy(move || log_in(&sessions, "N7LEM", Login { roles: Role::Sysop.into() }))
        };
        let mine = log_in(&sessions, "VK2DOT", Login::default());
        let theirs = other.join().expect("the other thread");
        assert_ne!(mine, theirs);
        assert_eq!(check_session(&sessions, &jar(&mine)), Some((who("VK2DOT"), Roles::default())));
        assert_eq!(
            check_session(&sessions, &jar(&theirs)),
            Some((who("N7LEM"), Role::Sysop.into()))
        );
    });
}

#[test]
fn a_session_logged_out_while_a_request_checks_it_stays_out() {
    model(|| {
        let sessions = store();
        let key = log_in(&sessions, "N7LEM", Login::default());
        let checking = {
            let sessions = Arc::clone(&sessions);
            let key = key.clone();
            roomy(move || check_session(&sessions, &jar(&key)))
        };
        sessions.lock().expect("an unpoisoned lock").remove(&key);
        let checked = checking.join().expect("the checking thread");
        assert!(checked.is_none() || checked == Some((who("N7LEM"), Roles::default())));
        assert_eq!(check_session(&sessions, &jar(&key)), None);
    });
}
