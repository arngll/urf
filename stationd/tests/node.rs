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
use testkit::{ChildGuard, connect, free_ports, wait_for_port};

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
    let child = spawn_stationd(dir, &config);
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
        let mut sysop = connect(telnet_port, WITHIN);
        expect(&mut sysop, "user: ", WITHIN)?;
        say(&mut sysop, "N7LEM");
        expect(&mut sysop, "password: ", WITHIN)?;
        say(&mut sysop, "s3cret");
        expect(&mut sysop, "N7LEM > ", WITHIN)?;
        say(&mut sysop, "bbs");
        expect(&mut sysop, "Welcome to the BBS, N7LEM [Sysop].", WITHIN)?;
        say(&mut sysop, "b");
        say(&mut sysop, "b");

        let mut user = login(telnet_port, "K1ABC")?;
        say(&mut user, "bbs");
        expect(&mut user, "Welcome to the BBS, K1ABC.", WITHIN)?;
        say(&mut user, "pa hunter2");
        expect(&mut user, "Password updated.", WITHIN)?;
        say(&mut user, "b");
        say(&mut user, "b");

        let mut pop3 = connect(pop3_port, WITHIN);
        expect(&mut pop3, "+OK N7LEM ubb POP3 server ready", WITHIN)?;
        say(&mut pop3, "USER K1ABC");
        expect(&mut pop3, "+OK User K1ABC accepted", WITHIN)?;
        say(&mut pop3, "PASS hunter2");
        expect(&mut pop3, "+OK", WITHIN)?;
        say(&mut pop3, "QUIT");

        let mut wrong = connect(pop3_port, WITHIN);
        expect(&mut wrong, "+OK", WITHIN)?;
        say(&mut wrong, "USER K1ABC");
        expect(&mut wrong, "+OK", WITHIN)?;
        say(&mut wrong, "PASS nope");
        expect(&mut wrong, "-ERR", WITHIN)?;
        Ok(())
    });
}

#[test]
fn a_message_forwarded_by_an_fbb_peer_is_read_by_its_user_over_telnet() {
    let dir = tempfile::tempdir().unwrap();
    let (stationd, ports) = the_station(dir.path());
    let (telnet_port, relay_port) = (ports.telnet, ports.relay);
    against(&stationd, || {
        let mut peer = connect(relay_port, WITHIN);
        say(&mut peer, "W1AW");
        expect(&mut peer, "Password :", WITHIN)?;
        say(&mut peer, "anything");
        let greeting = expect(&mut peer, ">", WITHIN)?;
        if !greeting.contains("[ubb-") {
            return Err(format!("our SID first: {greeting:?}"));
        }
        say(&mut peer, "[LinBPQ-6.0.24-B2FWIHJM$]");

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
            say(&mut peer, line);
        }
        say(&mut peer, &checksum);
        let answer = expect(&mut peer, "FS ", WITHIN)?;
        if !answer.contains("FS +") {
            return Err(format!("the proposal is accepted: {answer:?}"));
        }
        peer.write_all(&framed).unwrap();
        expect(&mut peer, "FF", WITHIN)?;
        say(&mut peer, "FQ");

        let mut user = login(telnet_port, "K1ABC")?;
        say(&mut user, "bbs");
        expect(&mut user, "K1ABC BBS>", WITHIN)?;
        say(&mut user, "LM");
        let listing = expect(&mut user, "K1ABC BBS>", WITHIN)?;
        if !(listing.contains("W1AW") && listing.contains("From the peer")) {
            return Err(format!("the listing: {listing:?}"));
        }
        say(&mut user, "R 1");
        let read = expect(&mut user, "K1ABC BBS>", WITHIN)?;
        if !read.contains("the peer sends its regards") {
            return Err(format!("the message: {read:?}"));
        }
        say(&mut user, "B");
        Ok(())
    });
}

#[test]
fn a_user_runs_the_node_and_bbs_commands_over_telnet() {
    let dir = tempfile::tempdir().unwrap();
    let (stationd, ports) = the_station(dir.path());
    let telnet_port = ports.telnet;
    against(&stationd, || {
        let mut alice = login(telnet_port, "K1ABC")?;
        say(&mut alice, "v");
        let version = expect(&mut alice, "N7LEM > ", WITHIN)?;
        if !version.contains(&format!("unode {}", env!("CARGO_PKG_VERSION"))) {
            return Err(format!("version: {version:?}"));
        }
        say(&mut alice, "nosuchcommand");
        let unknown = expect(&mut alice, "N7LEM > ", WITHIN)?;
        if !unknown.contains("*** Unknown command: nosuchcommand") {
            return Err(format!("unknown: {unknown:?}"));
        }
        say(&mut alice, "bbs");
        expect(&mut alice, "K1ABC BBS>", WITHIN)?;
        say(&mut alice, "sp w1aw");
        expect(&mut alice, "Subject:", WITHIN)?;
        say(&mut alice, "Lunch");
        expect(&mut alice, "Enter message body", WITHIN)?;
        say(&mut alice, "Noon at the club?");
        say(&mut alice, "/EX");
        let sent = expect(&mut alice, "K1ABC BBS>", WITHIN)?;
        if !sent.contains("Message 1 saved.") {
            return Err(format!("sent: {sent:?}"));
        }
        say(&mut alice, "l [from k1abc]");
        let listing = expect(&mut alice, "K1ABC BBS>", WITHIN)?;
        if !listing.contains("Lunch") {
            return Err(format!("listing: {listing:?}"));
        }
        say(&mut alice, "node");
        expect(&mut alice, "N7LEM > ", WITHIN)?;
        say(&mut alice, "b");

        let mut bob = login(telnet_port, "W1AW")?;
        say(&mut bob, "bbs");
        expect(&mut bob, "W1AW BBS>", WITHIN)?;
        say(&mut bob, "r [mine]");
        let read = expect(&mut bob, "W1AW BBS>", WITHIN)?;
        if !read.contains("Noon at the club?") {
            return Err(format!("read: {read:?}"));
        }
        say(&mut bob, "b");
        Ok(())
    });
}
