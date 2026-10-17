// SPDX-License-Identifier: ISC

use std::io::Write;
use std::path::Path;

use urf::mail::fbb::lzhuf;
use urf::mail::fbb::proposal;
use urf::mail::fbb::proposal::Kind;
use urf::mail::fbb::proposal::Proposal;
use urf::mail::fbb::transfer;
use urf::types::message;

mod support;
use support::*;
use testkit::{ChildGuard, Telnet, free_ports, wait_for_port};

struct Ports {
    telnet: u16,
    pop3: u16,
    relay: u16,
}

fn the_station(dir: &Path) -> (ChildGuard, Ports) {
    let [telnet, pop3, relay] = free_ports::<3>();
    let data = dir.join("data");
    let config = format!(
        r#"{}services {{
    telnet {{
        address tcp "127.0.0.1" {telnet}
    }}
    relay {{
        address tcp "127.0.0.1" {relay}
    }}
    bbs {{
        pop3 {{
            address tcp "127.0.0.1" {pop3}
        }}
    }}
}}
"#,
        station(&data)
    );
    std::fs::create_dir_all(&data).unwrap();
    let child = stationd_up(dir, &config, DEBUG);
    for port in [telnet, pop3, relay] {
        wait_for_port("stationd", port, WITHIN);
    }
    (child, Ports { telnet, pop3, relay })
}

#[test]
fn the_sysop_and_a_user_authenticate_against_the_identity_database() {
    let dir = tempfile::tempdir().unwrap();
    add_sysop(&dir.path().join("data"), "N7LEM", "s3cret");
    let (stationd, ports) = the_station(dir.path());
    let (telnet_port, pop3_port) = (ports.telnet, ports.pop3);
    against(&stationd, || {
        let mut sysop = Telnet::connect(telnet_port, WITHIN);
        sysop.try_expect("user: ", WITHIN)?;
        sysop.say("N7LEM");
        sysop.try_expect("password: ", WITHIN)?;
        sysop.say("s3cret");
        sysop.try_expect("N7LEM > ", WITHIN)?;
        sysop.say("bbs");
        sysop.try_expect("Welcome to the BBS, N7LEM [Sysop].", WITHIN)?;
        sysop.say("b");
        sysop.say("b");

        let mut user = login(telnet_port, "K1ABC", "N7LEM")?;
        user.say("bbs");
        user.try_expect("Welcome to the BBS, K1ABC.", WITHIN)?;
        user.say("pa hunter2");
        user.try_expect("Password updated.", WITHIN)?;
        user.say("b");
        user.say("b");

        let mut pop3 = Telnet::connect(pop3_port, WITHIN);
        pop3.try_expect("+OK N7LEM ubb POP3 server ready", WITHIN)?;
        pop3.say("USER K1ABC");
        pop3.try_expect("+OK User K1ABC accepted", WITHIN)?;
        pop3.say("PASS hunter2");
        pop3.try_expect("+OK", WITHIN)?;
        pop3.say("QUIT");

        let mut wrong = Telnet::connect(pop3_port, WITHIN);
        wrong.try_expect("+OK", WITHIN)?;
        wrong.say("USER K1ABC");
        wrong.try_expect("+OK", WITHIN)?;
        wrong.say("PASS nope");
        wrong.try_expect("-ERR", WITHIN)?;
        Ok(())
    });
}

#[test]
fn a_message_forwarded_by_an_fbb_peer_is_read_by_its_user_over_telnet() {
    let dir = tempfile::tempdir().unwrap();
    let (stationd, ports) = the_station(dir.path());
    let (telnet_port, relay_port) = (ports.telnet, ports.relay);
    against(&stationd, || {
        let mut peer = Telnet::connect(relay_port, WITHIN);
        peer.say("W1AW");
        peer.try_expect("Password :", WITHIN)?;
        peer.say("anything");
        let greeting = peer.try_expect(">", WITHIN)?;
        if !greeting.contains("[ubb-") {
            return Err(format!("our SID first: {greeting:?}"));
        }
        peer.say("[LinBPQ-6.0.24-B2FWIHJM$]");

        let body = b"Hello K1ABC,\r\nthe peer sends its regards.\r\n";
        let packed = lzhuf::compress(body, lzhuf::Framing::B0).unwrap();
        let framed = transfer::encode("From the peer", &packed, 0).unwrap();
        let proposal = Proposal::Message(proposal::Message {
            format: Kind::Binary,
            header: proposal::Header {
                msg_type: message::Type::Personal,
                from: "W1AW".into(),
                to: "K1ABC".into(),
                at_bbs: urf::types::message::At::new("N7LEM"),
                bid: urf::types::message::Bid::new("1_W1AW").unwrap(),
            },
            size: body.len(),
        });
        let (lines, checksum) = proposal::encode_proposals(std::slice::from_ref(&proposal));
        for line in &lines {
            peer.say(line);
        }
        peer.say(&checksum);
        let answer = peer.try_expect("FS ", WITHIN)? + &peer.try_expect("\r", WITHIN)?;
        if !answer.contains("FS +") {
            return Err(format!("the proposal is accepted: {answer:?}"));
        }
        peer.write_all(&framed).unwrap();
        peer.try_expect("FF", WITHIN)?;
        peer.say("FQ");

        let mut user = login(telnet_port, "K1ABC", "N7LEM")?;
        user.say("bbs");
        user.try_expect("K1ABC BBS>", WITHIN)?;
        user.say("LM");
        let listing = user.try_expect("K1ABC BBS>", WITHIN)?;
        if !(listing.contains("W1AW") && listing.contains("From the peer")) {
            return Err(format!("the listing: {listing:?}"));
        }
        user.say("R 1");
        let read = user.try_expect("K1ABC BBS>", WITHIN)?;
        if !read.contains("the peer sends its regards") {
            return Err(format!("the message: {read:?}"));
        }
        user.say("B");
        Ok(())
    });
}

#[test]
fn a_user_runs_the_node_and_bbs_commands_over_telnet() {
    let dir = tempfile::tempdir().unwrap();
    let (stationd, ports) = the_station(dir.path());
    let telnet_port = ports.telnet;
    against(&stationd, || {
        let mut alice = login(telnet_port, "K1ABC", "N7LEM")?;
        alice.say("v");
        let version = alice.try_expect("N7LEM > ", WITHIN)?;
        if !version.contains(&format!("unode {}", env!("CARGO_PKG_VERSION"))) {
            return Err(format!("version: {version:?}"));
        }
        alice.say("nosuchcommand");
        let unknown = alice.try_expect("N7LEM > ", WITHIN)?;
        if !unknown.contains("*** Unknown command: nosuchcommand") {
            return Err(format!("unknown: {unknown:?}"));
        }
        alice.say("bbs");
        alice.try_expect("K1ABC BBS>", WITHIN)?;
        alice.say("sp w1aw");
        alice.try_expect("Subject:", WITHIN)?;
        alice.say("Lunch");
        alice.try_expect("Enter message body", WITHIN)?;
        alice.say("Noon at the club?");
        alice.say("/EX");
        let sent = alice.try_expect("K1ABC BBS>", WITHIN)?;
        if !sent.contains("Message 1 saved.") {
            return Err(format!("sent: {sent:?}"));
        }
        alice.say("l [from k1abc]");
        let listing = alice.try_expect("K1ABC BBS>", WITHIN)?;
        if !listing.contains("Lunch") {
            return Err(format!("listing: {listing:?}"));
        }
        alice.say("node");
        alice.try_expect("N7LEM > ", WITHIN)?;
        alice.say("b");

        let mut bob = login(telnet_port, "W1AW", "N7LEM")?;
        bob.say("bbs");
        bob.try_expect("W1AW BBS>", WITHIN)?;
        bob.say("r [mine]");
        let read = bob.try_expect("W1AW BBS>", WITHIN)?;
        if !read.contains("Noon at the club?") {
            return Err(format!("read: {read:?}"));
        }
        bob.say("b");
        Ok(())
    });
}
