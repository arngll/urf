// SPDX-License-Identifier: ISC

//! Design: [session-daemon](/docs/stationd/design/session-daemon.md), Testing.

use std::io::Write;
use std::time::Duration;

use urf::mail::fbb::lzhuf;
use urf::mail::fbb::proposal;
use urf::mail::fbb::proposal::Kind;
use urf::mail::fbb::proposal::Proposal;
use urf::mail::fbb::transfer;
use urf::types::message;

mod support;
use support::*;

fn ubbnode_with_relay(dir: &std::path::Path, daemon: &Daemon) -> std::path::PathBuf {
    write_config(
        dir,
        &format!(
            r#"
{}{}
services {{
    telnet {{
        address tcp "127.0.0.1" 0
    }}
    bbs {{
        smtp {{
            address tcp "127.0.0.1" 0
        }}
    }}
    relay {{
        address tcp "127.0.0.1" 0
    }}
}}
"#,
            station(&dir.join("data")),
            daemon.section()
        ),
    )
}

/// An FBB peer connects to the relay port, proposes one personal
/// message in FB framing, and sends its body; the user it is for
/// then lists and reads it over telnet.
#[test]
#[ignore = "urf-5l8.10: telnet reaches ubbnode once stationd spawns it per session"]
fn a_message_forwarded_by_an_fbb_peer_is_read_by_its_user_over_telnet() {
    let dir = scratch_dir();
    let daemon = Daemon::start(dir.path());
    let config = ubbnode_with_relay(dir.path(), &daemon);
    let child = spawn_ubbnode(&config);
    let telnet_port = daemon.child.bound("telnet", Duration::from_secs(10)).port();
    let relay_port = child.bound("Relay", Duration::from_secs(10)).port();
    against(vec![daemon.child, child], || {
        let mut peer = connect(relay_port, Duration::from_secs(10));
        say(&mut peer, "W1AW");
        expect(&mut peer, "Password :", Duration::from_secs(5))?;
        say(&mut peer, "anything");
        let greeting = expect(&mut peer, ">", Duration::from_secs(5))?;
        if !greeting.contains("[ubb-") {
            return Err(format!("our SID first: {greeting:?}"));
        }
        say(&mut peer, "[LinBPQ-6.0.24-B2FWIHJM$]");

        let body = b"Hello K1ABC,\r\nthe peer sends its regards.\r\n";
        let packed = lzhuf::compress(body, lzhuf::Framing::B0).unwrap();
        let framed = transfer::encode("From the peer", &packed, 0).unwrap();
        let proposal = Proposal::Message(proposal::Message {
            format: Kind::Binary,
            msg_type: message::Type::Personal,
            from: "W1AW".into(),
            to: "K1ABC".into(),
            at_bbs: urf::types::message::At::new("N7LEM"),
            bid: urf::types::message::Bid::new("1_W1AW").unwrap(),
            size: body.len(),
        });
        let (lines, checksum) = proposal::encode_proposals(std::slice::from_ref(&proposal));
        for line in &lines {
            say(&mut peer, line);
        }
        say(&mut peer, &checksum);
        let answer = expect(&mut peer, "FS ", Duration::from_secs(5))?;
        if !answer.contains("FS +") {
            return Err(format!("the proposal is accepted: {answer:?}"));
        }
        peer.write_all(&framed).unwrap();
        expect(&mut peer, "FF", Duration::from_secs(5))?;
        say(&mut peer, "FQ");

        let mut user = login(telnet_port, "K1ABC")?;
        say(&mut user, "bbs");
        expect(&mut user, "K1ABC BBS>", Duration::from_secs(5))?;
        say(&mut user, "LM");
        let listing = expect(&mut user, "K1ABC BBS>", Duration::from_secs(5))?;
        if !(listing.contains("W1AW") && listing.contains("From the peer")) {
            return Err(format!("the listing: {listing:?}"));
        }
        say(&mut user, "R 1");
        let read = expect(&mut user, "K1ABC BBS>", Duration::from_secs(5))?;
        if !read.contains("the peer sends its regards") {
            return Err(format!("the message: {read:?}"));
        }
        say(&mut user, "B");
        Ok(())
    });
}

/// A user's flow: log in, ask the node, enter the BBS, send a
/// message to another user, list it, and leave; the other user
/// reads it.
#[test]
#[ignore = "urf-5l8.10: telnet reaches ubbnode once stationd spawns it per session"]
fn a_user_runs_the_node_and_bbs_commands_over_telnet() {
    let dir = scratch_dir();
    let daemon = Daemon::start(dir.path());
    let config = ubbnode_with_relay(dir.path(), &daemon);
    let child = spawn_ubbnode(&config);
    let telnet_port = daemon.child.bound("telnet", Duration::from_secs(10)).port();
    let _relay_port = child.bound("Relay", Duration::from_secs(10)).port();
    against(vec![daemon.child, child], || {
        let mut alice = login(telnet_port, "K1ABC")?;
        say(&mut alice, "v");
        let version = expect(&mut alice, "N7LEM > ", Duration::from_secs(5))?;
        if !version.contains(&format!("unode {}", env!("CARGO_PKG_VERSION"))) {
            return Err(format!("version: {version:?}"));
        }
        say(&mut alice, "nosuchcommand");
        let unknown = expect(&mut alice, "N7LEM > ", Duration::from_secs(5))?;
        if !unknown.contains("*** Unknown command: nosuchcommand") {
            return Err(format!("unknown: {unknown:?}"));
        }
        say(&mut alice, "bbs");
        expect(&mut alice, "K1ABC BBS>", Duration::from_secs(5))?;
        say(&mut alice, "sp w1aw");
        expect(&mut alice, "Subject:", Duration::from_secs(5))?;
        say(&mut alice, "Lunch");
        expect(&mut alice, "Enter message body", Duration::from_secs(5))?;
        say(&mut alice, "Noon at the club?");
        say(&mut alice, "/EX");
        let sent = expect(&mut alice, "K1ABC BBS>", Duration::from_secs(5))?;
        if !sent.contains("Message 1 saved.") {
            return Err(format!("sent: {sent:?}"));
        }
        say(&mut alice, "l [from k1abc]");
        let listing = expect(&mut alice, "K1ABC BBS>", Duration::from_secs(5))?;
        if !listing.contains("Lunch") {
            return Err(format!("listing: {listing:?}"));
        }
        say(&mut alice, "node");
        expect(&mut alice, "N7LEM > ", Duration::from_secs(5))?;
        say(&mut alice, "b");

        let mut bob = login(telnet_port, "W1AW")?;
        say(&mut bob, "bbs");
        expect(&mut bob, "W1AW BBS>", Duration::from_secs(5))?;
        say(&mut bob, "r [mine]");
        let read = expect(&mut bob, "W1AW BBS>", Duration::from_secs(5))?;
        if !read.contains("Noon at the club?") {
            return Err(format!("read: {read:?}"));
        }
        say(&mut bob, "b");
        Ok(())
    });
}
