// SPDX-License-Identifier: ISC

use std::fs;
use std::path::Path;
use std::time::Duration;

use protocol::arngll::beacon::{Beacon, MacCommand, Nonce};
use protocol::arngll::counter::ASK_LIFETIME;
use protocol::arngll::security::Key;
use protocol::arngll::{FrameType, KeyId, MicLen};

use super::*;
use urf::arngll::testing::ham;

impl Port {
    pub(crate) fn seal(&self, info: &FrameInfo, payload: &[u8]) -> Result<Vec<u8>, NotSent> {
        self.ours(info.clone(), payload)?.send(Vec::from)
    }
}

fn shared() -> Key {
    Key::new(*b"n7lem-nj7p key!!")
}

fn for_all() -> Key {
    Key::new(*b"the index key #1")
}

fn data(dst: &str, src: &str) -> FrameInfo {
    FrameInfo::data(ham(dst), ham(src), None)
}

fn started(security: ArngllSecurity) -> Port {
    Port::start(security).unwrap()
}

/// The counter a sealed frame went with.
fn counter_of(wire: &[u8]) -> u32 {
    FrameInfo::parse(wire).unwrap().0.security().unwrap().counter()
}

/// What `port` hears of `wire`.
fn heard<'a>(port: &Port, wire: &'a [u8]) -> Result<Cow<'a, [u8]>, NotHeard> {
    heard_at(port, wire, Instant::now())
}

fn heard_at<'a>(port: &Port, wire: &'a [u8], now: Instant) -> Result<Cow<'a, [u8]>, NotHeard> {
    let (info, payload) = FrameInfo::parse(wire).unwrap();
    port.hear(&info, payload, wire, now)
}

fn finds((hearer, us): (&Port, &str), (peer, them): (&Port, &str)) {
    let beacon = beacon_echoing(hearer.ask(ham(them), Instant::now()).unwrap());
    let answer = peer.seal(&data(us, them).as_type(FrameType::Beacon), &beacon).unwrap();
    assert_eq!(heard(hearer, &answer), Ok(Cow::Borrowed(&beacon[..])));
}

fn counter_file(file: &Path) -> String {
    fs::read_to_string(file).unwrap()
}

#[test]
fn a_port_reserves_a_block_of_counters_before_it_seals_and_starts_past_it() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("vhf.counter");
    let security = || ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared());
    let to_nj7p = data("NJ7P", "N7LEM");

    let port = started(security());
    assert_eq!(counter_file(&file), "1000\n");
    assert_eq!(counter_of(&port.seal(&to_nj7p, b"one").unwrap()), 0);
    drop(port);

    let port = started(security());
    assert_eq!(counter_file(&file), "2000\n", "what was left is skipped");
    for counter in 1000..2000 {
        assert_eq!(counter_of(&port.seal(&to_nj7p, b"on").unwrap()), counter);
    }
    assert_eq!(counter_file(&file), "2000\n");
    assert_eq!(counter_of(&port.seal(&to_nj7p, b"on").unwrap()), 2000);
    assert_eq!(counter_file(&file), "3000\n", "stored before 2000 went");
}

#[test]
fn no_frame_is_sealed_until_the_one_sealed_before_it_has_been_sent() {
    let dir = tempfile::tempdir().unwrap();
    let port =
        started(ArngllSecurity::keyless(dir.path().join("vhf.counter")).sharing("NJ7P", shared()));
    let to_nj7p = data("NJ7P", "N7LEM");
    let (sends, sent) = std::sync::mpsc::channel();
    let (port, to_nj7p, sends) = (&port, &to_nj7p, &sends);
    std::thread::scope(|threads| {
        port.ours(to_nj7p.clone(), b"first")
            .unwrap()
            .send(|first| {
                threads.spawn(move || {
                    port.ours(to_nj7p.clone(), b"second").unwrap().send(|second| {
                        sends.send(counter_of(&second)).unwrap();
                    })
                });
                std::thread::sleep(Duration::from_millis(50));
                sends.send(counter_of(&first)).unwrap();
            })
            .unwrap();
    });
    assert_eq!(sent.try_iter().collect::<Vec<u32>>(), [0, 1]);
}

#[test]
fn two_stations_sharing_a_key_hear_each_other_and_a_frame_once() {
    let dir = tempfile::tempdir().unwrap();
    let n7lem = started(ArngllSecurity::keyless(dir.path().join("a")).sharing("NJ7P", shared()));
    let nj7p = started(ArngllSecurity::keyless(dir.path().join("b")).sharing("N7LEM", shared()));
    finds((&nj7p, "NJ7P"), (&n7lem, "N7LEM"));
    finds((&n7lem, "N7LEM"), (&nj7p, "NJ7P"));

    let wire = n7lem.seal(&data("NJ7P", "N7LEM"), b"hello").unwrap();
    let (info, payload) = FrameInfo::parse(&wire).unwrap();
    assert_eq!(info.security().map(|s| s.key()), Some(KeyId::Pair));
    assert_eq!(payload, b"hello", "authenticated, not encrypted");
    assert_eq!(heard(&nj7p, &wire), Ok(Cow::Borrowed(&b"hello"[..])));
    assert_eq!(heard(&nj7p, &wire), Err(NotHeard::Replay));

    let again = n7lem.seal(&data("NJ7P", "N7LEM"), b"again").unwrap();
    assert_eq!(heard(&nj7p, &again), Ok(Cow::Borrowed(&b"again"[..])));
    let back = nj7p.seal(&data("N7LEM", "NJ7P"), b"back").unwrap();
    assert_eq!(heard(&n7lem, &back), Ok(Cow::Borrowed(&b"back"[..])));
}

#[test]
fn a_mic_shorter_than_the_port_asks_for_is_not_heard() {
    let dir = tempfile::tempdir().unwrap();
    let short = started(
        ArngllSecurity::keyless(dir.path().join("a"))
            .with_mic(MicLen::Octets4)
            .sharing("NJ7P", shared()),
    );
    let long = started(
        ArngllSecurity::keyless(dir.path().join("b"))
            .with_mic(MicLen::Octets16)
            .sharing("N7LEM", shared()),
    );

    // A port that asks for sixteen octets of MIC hears no frame
    // sealed with four, however well it opens.
    let weak = short.seal(&data("NJ7P", "N7LEM"), b"weak").unwrap();
    assert_eq!(heard(&long, &weak), Err(NotHeard::ShortMic(MicLen::Octets4)));

    // A port that asks for four hears a longer one.
    finds((&short, "N7LEM"), (&long, "NJ7P"));
    let strong = long.seal(&data("N7LEM", "NJ7P"), b"strong").unwrap();
    assert_eq!(heard(&short, &strong), Ok(Cow::Borrowed(&b"strong"[..])));
}

#[test]
fn a_frame_altered_sealed_with_another_key_or_by_a_stranger_is_not_heard() {
    let dir = tempfile::tempdir().unwrap();
    let n7lem = started(ArngllSecurity::keyless(dir.path().join("a")).sharing("NJ7P", shared()));
    let nj7p = started(ArngllSecurity::keyless(dir.path().join("b")).sharing("N7LEM", shared()));
    let impostor = started(
        ArngllSecurity::keyless(dir.path().join("c"))
            .sharing("NJ7P", Key::new(*b"not the real key")),
    );

    let mut altered = n7lem.seal(&data("NJ7P", "N7LEM"), b"hello").unwrap();
    let at = altered.len() - 9;
    altered[at] ^= 0x01;
    assert_eq!(heard(&nj7p, &altered), Err(NotHeard::Open(security::Error::Forged)));

    let forged = impostor.seal(&data("NJ7P", "N7LEM"), b"hello").unwrap();
    assert_eq!(heard(&nj7p, &forged), Err(NotHeard::Open(security::Error::Forged)));

    let stranger = impostor.seal(&data("NJ7P", "W1AW"), b"hello").unwrap();
    assert_eq!(heard(&nj7p, &stranger), Err(NotHeard::NoKey));
}

#[test]
fn a_frame_to_a_station_with_no_pair_key_goes_by_the_index_key_or_not_at_all() {
    let dir = tempfile::tempdir().unwrap();
    let keyless = started(ArngllSecurity::keyless(dir.path().join("a")).sharing("NJ7P", shared()));
    assert_eq!(keyless.seal(&data("W1AW", "N7LEM"), b"hello"), Err(NotSent::NoKey(ham("W1AW"))));
    let to_all = FrameInfo::data(HamAddr::BROADCAST, ham("N7LEM"), None);
    assert_eq!(keyless.seal(&to_all, b"cq"), Err(NotSent::NoKey(HamAddr::BROADCAST)));

    let n7lem = started(
        ArngllSecurity::keyless(dir.path().join("b"))
            .sharing("NJ7P", shared())
            .sending_by(1, for_all()),
    );
    let w1aw = started(ArngllSecurity::keyless(dir.path().join("c")).indexing(1, for_all()));
    finds((&w1aw, "W1AW"), (&n7lem, "N7LEM"));
    let cq = n7lem.seal(&to_all, b"cq").unwrap();
    assert_eq!(FrameInfo::parse(&cq).unwrap().0.security().map(|s| s.key()), Some(KeyId::Index(1)));
    assert_eq!(heard(&w1aw, &cq), Ok(Cow::Borrowed(&b"cq"[..])));
    let paired = n7lem.seal(&data("NJ7P", "N7LEM"), b"hello").unwrap();
    assert_eq!(
        FrameInfo::parse(&paired).unwrap().0.security().map(|s| s.key()),
        Some(KeyId::Pair),
        "a pair key before the index key"
    );
}

#[test]
fn an_ack_goes_as_it_is_and_a_beacon_does_without_an_index_key() {
    let dir = tempfile::tempdir().unwrap();
    let heard_from = data("N7LEM", "NJ7P").with_ack_requested(true);
    let ack = protocol::arngll::relay::generate_ack(&heard_from, &heard_from.to_vec(b"x")).unwrap();
    let beacon = FrameInfo::data(HamAddr::BROADCAST, ham("N7LEM"), None).as_type(FrameType::Beacon);
    let says = Beacon { protocol: 90, params: vec![], nonce: None }.encode();

    let paired = started(ArngllSecurity::keyless(dir.path().join("a")).sharing("NJ7P", shared()));
    assert_eq!(paired.seal(&ack, &[]), Ok(ack.to_vec(&[])));
    assert_eq!(paired.seal(&beacon, &says), Ok(beacon.to_vec(&says)));

    let indexed = started(
        ArngllSecurity::keyless(dir.path().join("b"))
            .sharing("NJ7P", shared())
            .sending_by(1, for_all()),
    );
    assert_eq!(indexed.seal(&ack, &[]), Ok(ack.to_vec(&[])));
    let sealed = indexed.seal(&beacon, &says).unwrap();
    assert_eq!(
        FrameInfo::parse(&sealed).unwrap().0.security().map(|s| s.key()),
        Some(KeyId::Index(1))
    );
}

#[test]
fn an_unsecured_frame_is_heard_only_when_it_is_an_ack_a_beacon_or_a_beacon_request() {
    let dir = tempfile::tempdir().unwrap();
    let nj7p = started(ArngllSecurity::keyless(dir.path().join("b")).sharing("N7LEM", shared()));
    let plain = |info: FrameInfo, payload: &[u8]| info.to_vec(payload);

    let request = MacCommand::BeaconRequest { nonce: None }.encode();
    let report = MacCommand::SignalReportRequest.encode();
    let says = Beacon { protocol: 90, params: vec![], nonce: None }.encode();
    let sent = data("N7LEM", "NJ7P").with_ack_requested(true);
    let ack = protocol::arngll::relay::generate_ack(&sent, &sent.to_vec(b"x")).unwrap();

    let data_frame = plain(data("NJ7P", "N7LEM"), b"hello");
    assert_eq!(heard(&nj7p, &data_frame), Err(NotHeard::Unsecured));
    let reported = plain(data("NJ7P", "N7LEM").as_type(FrameType::MacCommand), &report);
    assert_eq!(heard(&nj7p, &reported), Err(NotHeard::Unsecured));

    let acked = plain(ack, &[]);
    assert_eq!(heard(&nj7p, &acked), Ok(Cow::Borrowed(&[][..])));
    let beaconed = plain(
        FrameInfo::data(HamAddr::BROADCAST, ham("N7LEM"), None).as_type(FrameType::Beacon),
        &says,
    );
    assert_eq!(heard(&nj7p, &beaconed), Ok(Cow::Borrowed(&says[..])));
    let asked = plain(
        FrameInfo::data(HamAddr::BROADCAST, ham("N7LEM"), None).as_type(FrameType::MacCommand),
        &request,
    );
    assert_eq!(heard(&nj7p, &asked), Ok(Cow::Borrowed(&request[..])));
}

#[test]
fn a_beacon_request_below_its_senders_counter_is_heard_and_teaches_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a");
    let n7lem_security = || ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared());
    let nj7p = started(ArngllSecurity::keyless(dir.path().join("b")).sharing("N7LEM", shared()));
    let to_nj7p = data("NJ7P", "N7LEM");

    let n7lem = started(n7lem_security());
    finds((&nj7p, "NJ7P"), (&n7lem, "N7LEM"));
    for _ in 0..2 {
        let wire = n7lem.seal(&to_nj7p, b"early").unwrap();
        assert!(heard(&nj7p, &wire).is_ok());
    }
    drop(n7lem);

    // N7LEM's counter goes back, as when its file is begun again.
    fs::remove_file(&file).unwrap();
    let n7lem = started(n7lem_security());
    let stale = n7lem.seal(&to_nj7p, b"stale").unwrap();
    assert_eq!(counter_of(&stale), 0);
    assert_eq!(heard(&nj7p, &stale), Err(NotHeard::Replay));

    let request = MacCommand::BeaconRequest { nonce: Some(Nonce::new(&[9, 9]).unwrap()) }.encode();
    let asked = n7lem.seal(&to_nj7p.clone().as_type(FrameType::MacCommand), &request).unwrap();
    assert_eq!(counter_of(&asked), 1);
    assert_eq!(heard(&nj7p, &asked), Ok(Cow::Borrowed(&request[..])));
    let still_stale = n7lem.seal(&to_nj7p, b"still").unwrap();
    assert_eq!(
        heard(&nj7p, &still_stale),
        Err(NotHeard::Replay),
        "a request says nothing of the frames after it"
    );
    assert_eq!(heard(&nj7p, &asked), Ok(Cow::Borrowed(&request[..])), "a request is heard again");
    let fresh = n7lem.seal(&to_nj7p, b"fresh").unwrap();
    assert_eq!(counter_of(&fresh), 3);
    assert_eq!(heard(&nj7p, &fresh), Ok(Cow::Borrowed(&b"fresh"[..])));
}

#[test]
fn a_relay_opens_a_frame_with_the_senders_key_and_seals_it_with_the_next_stations() {
    let dir = tempfile::tempdir().unwrap();
    let first_hop = Key::new(*b"n7lem-vk3xx key!");
    let second_hop = Key::new(*b"vk3xx-nj7p key!!");
    let n7lem =
        started(ArngllSecurity::keyless(dir.path().join("a")).sharing("VK3XX", first_hop.clone()));
    let vk3xx = started(
        ArngllSecurity::keyless(dir.path().join("c"))
            .sharing("N7LEM", first_hop)
            .sharing("NJ7P", second_hop.clone()),
    );
    let nj7p = started(ArngllSecurity::keyless(dir.path().join("b")).sharing("VK3XX", second_hop));
    finds((&vk3xx, "VK3XX"), (&n7lem, "N7LEM"));
    finds((&nj7p, "NJ7P"), (&vk3xx, "VK3XX"));

    let inbound =
        FrameInfo::data(ham("NJ7P"), ham("N7LEM"), Some((ham("VK3XX"), Direction::Inbound)));
    let wire = n7lem.seal(&inbound, b"via").unwrap();
    assert_eq!(heard(&nj7p, &wire), Err(NotHeard::NoKey), "N7LEM's to VK3XX");
    let (info, _) = FrameInfo::parse(&wire).unwrap();
    let payload = heard(&vk3xx, &wire).unwrap();
    let relayed = protocol::arngll::relay::relay(&info, &[ham("VK3XX")]).unwrap();
    let onward = vk3xx.sent_on(relayed, &payload).unwrap().send(Vec::from).unwrap();
    assert_eq!(heard(&nj7p, &onward), Ok(Cow::Borrowed(&b"via"[..])));
}

#[test]
fn a_relay_sends_on_encrypted_what_came_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let vk3xx = started(ArngllSecurity::keyless(dir.path().join("c")).sharing("NJ7P", shared()));
    let encrypted = Security::authenticated(KeyId::Pair, 7, MicLen::Octets8).encrypting(true);
    let relayed =
        FrameInfo::data(ham("NJ7P"), ham("N7LEM"), Some((ham("VK3XX"), Direction::Outbound)))
            .with_security(Some(encrypted));
    let onward = vk3xx.sent_on(relayed, b"secret").unwrap().send(Vec::from).unwrap();
    let (sent, payload) = FrameInfo::parse(&onward).unwrap();
    assert!(sent.security().unwrap().encrypted());
    assert_ne!(payload, b"secret");
    let (_, opened) = security::open(&shared(), &onward).unwrap();
    assert_eq!(opened, b"secret");
}

#[test]
fn a_counter_not_reserved_in_its_file_is_not_used() {
    let dir = tempfile::tempdir().unwrap();
    let keys = dir.path().join("keys");
    fs::create_dir(&keys).unwrap();
    let file = keys.join("vhf.counter");
    let port = started(ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared()));
    let to_nj7p = data("NJ7P", "N7LEM");
    for counter in 0..1000 {
        assert_eq!(counter_of(&port.seal(&to_nj7p, b"on").unwrap()), counter);
    }

    fs::remove_dir_all(&keys).unwrap();
    let refused = Err(NotSent::Storage(io::ErrorKind::NotFound));
    assert_eq!(port.seal(&to_nj7p, b"on"), refused);
    assert_eq!(port.seal(&to_nj7p, b"on"), refused, "nor the next");

    fs::create_dir(&keys).unwrap();
    assert_eq!(counter_of(&port.seal(&to_nj7p, b"on").unwrap()), 1000);
    assert_eq!(counter_file(&file), "2000\n");
}

#[test]
fn a_used_up_counter_seals_nothing_and_a_file_that_is_no_counter_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("vhf.counter");
    fs::write(&file, "4294967295\n").unwrap();
    let port = started(ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared()));
    assert_eq!(port.seal(&data("NJ7P", "N7LEM"), b"no"), Err(NotSent::Exhausted));

    fs::write(&file, "not a counter\n").unwrap();
    let refused = Port::start(ArngllSecurity::keyless(file.clone())).err().unwrap();
    assert_eq!(refused.kind(), io::ErrorKind::InvalidData);
    assert_eq!(counter_file(&file), "not a counter\n", "left as it was");
}

#[test]
fn a_port_whose_counter_file_is_missing_does_not_start_and_begins_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("vhf.counter");
    let security = ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared());
    fs::remove_file(&file).unwrap();

    let refused = Port::start(security.clone()).err().unwrap();
    assert_eq!(refused.kind(), io::ErrorKind::NotFound);
    assert_eq!(
        refused.to_string(),
        format!(
            "{}: the frame counter's file is missing; change the port's keys if they were ever \
             used, and then begin the file with 0",
            file.display()
        )
    );
    assert!(!file.exists());

    fs::write(&file, "0\n").unwrap();
    let port = started(security);
    assert_eq!(counter_file(&file), "1000\n");
    assert_eq!(counter_of(&port.seal(&data("NJ7P", "N7LEM"), b"one").unwrap()), 0);
}

#[test]
fn a_nonce_cannot_be_guessed_from_a_stations_state() {
    // Two stations starting from the same counter file are in
    // the same state.  If the nonce came from that state, an
    // attacker who can read it -- or run a second copy -- would
    // know every challenge in advance, and a beacon answering a
    // challenge is what rolls a peer's replay window back.
    let dir = tempfile::tempdir().unwrap();
    let same =
        |name: &str| ArngllSecurity::keyless(dir.path().join(name)).sharing("N7LEM", shared());
    let one = started(same("one.counter"));
    let two = started(same("two.counter"));
    let peer = ham("N7LEM");
    let first = one.ask(peer, Instant::now()).unwrap();
    assert_ne!(first, two.ask(peer, Instant::now()).unwrap(), "the same state, a different nonce");
    assert_ne!(first, started(same("three.counter")).ask(peer, Instant::now()).unwrap());

    // Asked again before it is answered, a station gives no nonce:
    // the one already outstanding stands.
    assert_eq!(one.ask(peer, Instant::now()), None);
}

/// A beacon a station asked for, echoing the nonce it asked with.
fn beacon_echoing(nonce: Nonce) -> Vec<u8> {
    Beacon { protocol: 1, params: Vec::new(), nonce: Some(nonce) }.encode()
}

#[test]
fn a_beacon_echoing_the_nonce_we_asked_with_says_where_a_peer_is_now() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("n7lem.counter");
    let n7lem_security = || ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared());
    let nj7p = started(
        ArngllSecurity::keyless(dir.path().join("nj7p.counter")).sharing("N7LEM", shared()),
    );
    let to_nj7p = data("NJ7P", "N7LEM");

    let n7lem = started(n7lem_security());
    finds((&nj7p, "NJ7P"), (&n7lem, "N7LEM"));
    assert!(heard(&nj7p, &n7lem.seal(&to_nj7p, b"early").unwrap()).is_ok());
    drop(n7lem);

    // N7LEM's counter goes back, as when its file is begun again.
    fs::remove_file(&file).unwrap();
    let n7lem = started(n7lem_security());
    let stale = n7lem.seal(&to_nj7p, b"stale").unwrap();
    assert_eq!(heard(&nj7p, &stale), Err(NotHeard::Replay));

    // NJ7P asks N7LEM for a beacon, with a nonce of its own.
    let nonce = nj7p.ask(ham("N7LEM"), Instant::now()).unwrap();
    let beacon = beacon_echoing(nonce);
    let answer = n7lem.seal(&to_nj7p.clone().as_type(FrameType::Beacon), &beacon).unwrap();

    assert_eq!(
        heard(&nj7p, &answer),
        Ok(Cow::Borrowed(&beacon[..])),
        "a beacon echoing our nonce is heard though its counter is behind"
    );
    let after = n7lem.seal(&to_nj7p, b"after").unwrap();
    assert!(
        heard(&nj7p, &after).is_ok(),
        "and the frames after it are heard: the peer is found again"
    );
}

#[test]
fn a_beacon_that_answers_after_a_minute_is_a_replay() {
    let (dir, nj7p, n7lem) = a_station_and_a_peer_it_has_heard();
    drop(n7lem);
    let security = ArngllSecurity::keyless(dir.path().join("again.counter"));
    let n7lem = started(security.sharing("NJ7P", shared()));
    let t0 = Instant::now();
    let beacon = beacon_echoing(nj7p.ask(ham("N7LEM"), t0).unwrap());
    let info = data("NJ7P", "N7LEM").as_type(FrameType::Beacon);
    let answer = n7lem.seal(&info, &beacon).unwrap();
    let late = t0 + ASK_LIFETIME;
    assert_eq!(heard_at(&nj7p, &answer, late), Err(NotHeard::Replay));
    let in_time = late - Duration::from_millis(1);
    assert_eq!(heard_at(&nj7p, &answer, in_time), Ok(Cow::Borrowed(&beacon[..])));
}

#[test]
fn a_beacon_heard_while_its_counter_is_fresh_does_not_set_the_counter_back_when_played_again() {
    let (_dir, nj7p, n7lem) = a_station_and_a_peer_it_has_heard();
    let to_nj7p = data("NJ7P", "N7LEM");
    let beacon = beacon_echoing(nj7p.ask(ham("N7LEM"), Instant::now()).unwrap());
    let answer = n7lem.seal(&to_nj7p.clone().as_type(FrameType::Beacon), &beacon).unwrap();
    let after = n7lem.seal(&to_nj7p, b"after").unwrap();
    assert!(heard(&nj7p, &answer).is_ok());
    assert!(heard(&nj7p, &after).is_ok());

    assert_eq!(heard(&nj7p, &answer), Err(NotHeard::Replay));
    assert_eq!(heard(&nj7p, &after), Err(NotHeard::Replay));
}

#[test]
fn a_beacon_first_heard_after_later_frames_does_not_set_the_counter_back() {
    let (_dir, nj7p, n7lem) = a_station_and_a_peer_it_has_heard();
    let to_nj7p = data("NJ7P", "N7LEM");
    let beacon = beacon_echoing(nj7p.ask(ham("N7LEM"), Instant::now()).unwrap());
    let answer = n7lem.seal(&to_nj7p.clone().as_type(FrameType::Beacon), &beacon).unwrap();
    let after = n7lem.seal(&to_nj7p, b"after").unwrap();
    assert!(heard(&nj7p, &after).is_ok());

    assert_eq!(heard(&nj7p, &answer), Err(NotHeard::Replay));
    assert_eq!(heard(&nj7p, &after), Err(NotHeard::Replay));
}

fn a_station_and_a_peer_it_has_heard() -> (tempfile::TempDir, Port, Port) {
    let dir = tempfile::tempdir().unwrap();
    let port = |file: &str, peer: &str| {
        started(ArngllSecurity::keyless(dir.path().join(file)).sharing(peer, shared()))
    };
    let (nj7p, n7lem) = (port("nj7p.counter", "N7LEM"), port("n7lem.counter", "NJ7P"));
    finds((&nj7p, "NJ7P"), (&n7lem, "N7LEM"));
    assert!(heard(&nj7p, &n7lem.seal(&data("NJ7P", "N7LEM"), b"early").unwrap()).is_ok());
    (dir, nj7p, n7lem)
}

#[test]
fn a_beacon_nobody_asked_for_moves_no_counter() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("n7lem.counter");
    let n7lem_security = || ArngllSecurity::keyless(file.clone()).sharing("NJ7P", shared());
    let nj7p = started(
        ArngllSecurity::keyless(dir.path().join("nj7p.counter")).sharing("N7LEM", shared()),
    );
    let to_nj7p = data("NJ7P", "N7LEM");

    let n7lem = started(n7lem_security());
    finds((&nj7p, "NJ7P"), (&n7lem, "N7LEM"));
    for _ in 0..5 {
        assert!(heard(&nj7p, &n7lem.seal(&to_nj7p, b"early").unwrap()).is_ok());
    }
    drop(n7lem);
    fs::remove_file(&file).unwrap();
    let n7lem = started(n7lem_security());

    let unasked = beacon_echoing(Nonce::new(&[1, 2, 3]).unwrap());
    let answer = n7lem.seal(&to_nj7p.clone().as_type(FrameType::Beacon), &unasked).unwrap();
    assert_eq!(
        heard(&nj7p, &answer),
        Err(NotHeard::Replay),
        "a nonce this station never sent proves nothing"
    );

    // A nonce is spent when it is answered: the same beacon again
    // is a replay like any other.
    let nonce = nj7p.ask(ham("N7LEM"), Instant::now()).unwrap();
    let beacon = beacon_echoing(nonce);
    let asked_for = n7lem.seal(&to_nj7p.clone().as_type(FrameType::Beacon), &beacon).unwrap();
    assert!(heard(&nj7p, &asked_for).is_ok());
    assert_eq!(heard(&nj7p, &asked_for), Err(NotHeard::Replay));
}

#[test]
fn a_station_that_restarted_takes_no_recording_and_finds_its_peer_by_a_beacon() {
    let dir = tempfile::tempdir().unwrap();
    let nj7p_security =
        || ArngllSecurity::keyless(dir.path().join("nj7p.counter")).sharing("N7LEM", shared());
    let n7lem = started(
        ArngllSecurity::keyless(dir.path().join("n7lem.counter")).sharing("NJ7P", shared()),
    );
    let to_nj7p = data("NJ7P", "N7LEM");
    let nj7p = started(nj7p_security());
    finds((&nj7p, "NJ7P"), (&n7lem, "N7LEM"));
    let recorded = n7lem.seal(&to_nj7p, b"once").unwrap();
    assert!(heard(&nj7p, &recorded).is_ok());
    drop(nj7p);

    let nj7p = started(nj7p_security());
    assert_eq!(heard(&nj7p, &recorded), Err(NotHeard::Unknown));
    let next = n7lem.seal(&to_nj7p, b"next").unwrap();
    assert_eq!(heard(&nj7p, &next), Err(NotHeard::Unknown));
    finds((&nj7p, "NJ7P"), (&n7lem, "N7LEM"));
    assert_eq!(heard(&nj7p, &recorded), Err(NotHeard::Replay));
    assert_eq!(heard(&nj7p, &next), Err(NotHeard::Replay));
    let last = n7lem.seal(&to_nj7p, b"last").unwrap();
    assert_eq!(heard(&nj7p, &last), Ok(Cow::Borrowed(&b"last"[..])));
}

#[test]
fn a_beacon_request_from_a_station_not_known_is_heard_and_a_beacon_that_answers_nothing_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let port = |file: &str, peer: &str| {
        started(ArngllSecurity::keyless(dir.path().join(file)).sharing(peer, shared()))
    };
    let (nj7p, n7lem) = (port("nj7p.counter", "N7LEM"), port("n7lem.counter", "NJ7P"));
    let to_nj7p = data("NJ7P", "N7LEM");
    let request = MacCommand::BeaconRequest { nonce: Some(Nonce::new(&[9]).unwrap()) }.encode();
    let asked = n7lem.seal(&to_nj7p.clone().as_type(FrameType::MacCommand), &request).unwrap();
    assert_eq!(heard(&nj7p, &asked), Ok(Cow::Borrowed(&request[..])));
    let says = Beacon { protocol: 90, params: vec![], nonce: None }.encode();
    let beacon = to_nj7p.clone().as_type(FrameType::Beacon);
    let sealed = n7lem.seal(&beacon, &says).unwrap();
    assert_eq!(heard(&nj7p, &sealed), Err(NotHeard::Unknown));

    let echoing = beacon_echoing(nj7p.ask(ham("N7LEM"), Instant::now()).unwrap());
    let unsecured = beacon.to_vec(&echoing);
    assert_eq!(heard(&nj7p, &unsecured), Ok(Cow::Borrowed(&echoing[..])));
    let after = n7lem.seal(&to_nj7p, b"after").unwrap();
    assert_eq!(heard(&nj7p, &after), Err(NotHeard::Unknown), "an unsecured beacon teaches nothing");
}

#[test]
fn a_relayed_frame_given_another_relays_address_is_not_taken_again() {
    let dir = tempfile::tempdir().unwrap();
    let vk3xx = started(ArngllSecurity::keyless(dir.path().join("a")).sending_by(1, for_all()));
    let nj7p = started(ArngllSecurity::keyless(dir.path().join("b")).indexing(1, for_all()));
    finds((&nj7p, "NJ7P"), (&vk3xx, "VK3XX"));
    let from =
        |relay| FrameInfo::data(ham("NJ7P"), ham("N7LEM"), Some((ham(relay), Direction::Outbound)));
    let wire = vk3xx.seal(&from("VK3XX"), b"once").unwrap();
    assert!(heard(&nj7p, &wire).is_ok());

    let (sealed, payload) = FrameInfo::parse(&wire).unwrap();
    let renamed = from("VK3YY").with_security(sealed.security()).to_vec(payload);
    assert_eq!(heard(&nj7p, &renamed), Err(NotHeard::Unknown));
    assert!(nj7p.ask(ham("VK3YY"), Instant::now()).is_some());
    assert_eq!(heard(&nj7p, &renamed), Err(NotHeard::Unknown));
}
