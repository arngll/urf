// SPDX-License-Identifier: ISC

use std::io::Write;
use std::path::Path;

use urf_forward::fbb::lzhuf;
use urf_forward::fbb::proposal;
use urf_forward::fbb::proposal::Kind;
use urf_forward::fbb::proposal::Proposal;
use urf_forward::fbb::transfer;
use urf_mail::message;

use interop::stationd as support;
use support::*;
use testkit::{ChildGuard, Telnet};

struct Ports {
    telnet: u16,
    pop3: u16,
    relay: u16,
}

fn the_station(dir: &Path) -> (ChildGuard, Ports) {
    let data = dir.join("data");
    let config = format!(
        r#"{}services {{
    telnet {{
        address tcp "127.0.0.1" 0
    }}
    relay {{
        address tcp "127.0.0.1" 0
    }}
    bbs {{
        pop3 {{
            address tcp "127.0.0.1" 0
        }}
    }}
}}
"#,
        station(&data)
    );
    std::fs::create_dir_all(&data).unwrap();
    let mut child = stationd_up(dir, &config, DEBUG);
    let mut port = |service: &str| child.bound(service, WITHIN).port();
    let ports = Ports { telnet: port("telnet"), pop3: port("pop3"), relay: port("relay") };
    (child, ports)
}

#[test]
fn the_sysop_and_a_user_authenticate_against_the_identity_database() {
    let dir = tempfile::tempdir().unwrap();
    add_sysop(&dir.path().join("data"), "N7LEM", "s3cret");
    add_user(&dir.path().join("data"), "K1ABC", "hunter1");
    let (stationd, ports) = the_station(dir.path());
    let (telnet_port, pop3_port) = (ports.telnet, ports.pop3);
    against(&stationd, || {
        let mut sysop = Telnet::connect(telnet_port, WITHIN);
        sysop.hears("user: ")?;
        sysop.say("N7LEM");
        sysop.hears("password: ")?;
        sysop.say("s3cret");
        sysop.hears("N7LEM > ")?;
        sysop.say("bbs");
        sysop.hears("Welcome to the BBS, N7LEM [Sysop].")?;
        sysop.say("b");
        sysop.say("b");

        let mut user = with_a_password(telnet_port, "K1ABC", "hunter1")?;
        user.hears("N7LEM > ")?;
        user.say("bbs");
        user.hears("Welcome to the BBS, K1ABC.")?;
        user.say("pa hunter2");
        user.hears("Password updated.")?;
        user.say("b");
        user.say("b");

        let mut pop3 = Telnet::connect(pop3_port, WITHIN);
        pop3.hears("+OK N7LEM ubb POP3 server ready")?;
        pop3.say("USER K1ABC");
        pop3.hears("+OK User K1ABC accepted")?;
        pop3.say("PASS hunter2");
        pop3.hears("+OK")?;
        pop3.say("QUIT");

        let mut wrong = Telnet::connect(pop3_port, WITHIN);
        wrong.hears("+OK")?;
        wrong.say("USER K1ABC");
        wrong.hears("+OK")?;
        wrong.say("PASS nope");
        wrong.hears("-ERR")?;
        Ok(())
    });
}

#[test]
fn a_message_forwarded_by_an_fbb_peer_is_read_by_its_user_over_telnet() {
    let dir = tempfile::tempdir().unwrap();
    add_user(&dir.path().join("data"), "W1AW", "s3cret");
    let (stationd, ports) = the_station(dir.path());
    let (telnet_port, relay_port) = (ports.telnet, ports.relay);
    against(&stationd, || {
        let mut peer = Telnet::connect(relay_port, WITHIN);
        peer.say("W1AW");
        peer.hears("Password :")?;
        peer.say("s3cret");
        let greeting = peer.hears(">")?;
        if !greeting.contains("[ubb-") {
            return Err(format!("our SID first: {greeting:?}"));
        }
        peer.say("[LinBPQ-6.0.24-B2FWIHJM$]");

        let body = b"Hello K1ABC,\r\nthe peer sends its regards.\r\n";
        let packed = lzhuf::compress(body, lzhuf::Framing::B0).unwrap();
        let framed = transfer::encode(&"From the peer".into(), &packed, 0).unwrap();
        let proposal = Proposal::Message(proposal::Message {
            format: Kind::Binary,
            header: proposal::Header {
                msg_type: message::Type::Personal,
                from: urf_mail::message::testing::originator("W1AW"),
                to: urf_mail::message::testing::recipient("K1ABC"),
                at_bbs: urf_mail::message::At::new("N7LEM"),
                bid: urf_mail::message::Bid::new("1_W1AW").unwrap(),
            },
            size: body.len(),
        });
        let (lines, checksum) = proposal::encode_proposals(std::slice::from_ref(&proposal));
        for line in &lines {
            peer.say(std::str::from_utf8(line).unwrap());
        }
        peer.say(std::str::from_utf8(&checksum).unwrap());
        let answer = peer.hears("FS ")? + &peer.hears("\r")?;
        if !answer.contains("FS +") {
            return Err(format!("the proposal is accepted: {answer:?}"));
        }
        peer.write_all(&framed).unwrap();
        peer.hears("FF")?;
        peer.say("FQ");

        let mut user = login(telnet_port, "K1ABC", "N7LEM")?;
        user.say("bbs");
        user.hears("K1ABC BBS>")?;
        user.say("LM");
        let listing = user.hears("K1ABC BBS>")?;
        if !(listing.contains("W1AW") && listing.contains("From the peer")) {
            return Err(format!("the listing: {listing:?}"));
        }
        user.say("R 1");
        let read = user.hears("K1ABC BBS>")?;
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
        let version = alice.hears("N7LEM > ")?;
        if !version.contains(&format!("ubbnode {}", env!("CARGO_PKG_VERSION"))) {
            return Err(format!("version: {version:?}"));
        }
        alice.say("nosuchcommand");
        let unknown = alice.hears("N7LEM > ")?;
        if !unknown.contains("*** Unknown command: nosuchcommand") {
            return Err(format!("unknown: {unknown:?}"));
        }
        alice.say("bbs");
        alice.hears("K1ABC BBS>")?;
        alice.say("sp w1aw");
        alice.hears("Subject:")?;
        alice.say("Lunch");
        alice.hears("Enter message body")?;
        alice.say("Noon at the club?");
        alice.say("/EX");
        let sent = alice.hears("K1ABC BBS>")?;
        if !sent.contains("Message /K1ABC/SENT/1 saved.") {
            return Err(format!("sent: {sent:?}"));
        }
        alice.say("l [from k1abc]");
        let listing = alice.hears("K1ABC BBS>")?;
        if !listing.contains("Lunch") {
            return Err(format!("listing: {listing:?}"));
        }
        alice.say("node");
        alice.hears("N7LEM > ")?;
        alice.say("b");

        let mut bob = login(telnet_port, "W1AW", "N7LEM")?;
        bob.say("bbs");
        bob.hears("W1AW BBS>")?;
        bob.say("r [mine]");
        let read = bob.hears("W1AW BBS>")?;
        if !read.contains("Noon at the club?") {
            return Err(format!("read: {read:?}"));
        }
        bob.say("b");
        Ok(())
    });
}
