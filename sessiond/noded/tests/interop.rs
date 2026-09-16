// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Interop over TCP against a booted noded (usrv-9lw): an FBB peer
//! forwards a message over the relay port, and a user reads it over
//! telnet after running the node and BBS commands a user runs.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md), Testing.
//!
//! The FBB peer speaks what our relay speaks: callsign, any password,
//! SIDs both ways, an FB proposal batch with its checksum, the FS
//! answer, then each accepted body in FBB binary framing (the header
//! frame, data blocks and end marker of `transfer.rs`) without LZHUF
//! compression, which is what our receiver reads and our forwarder
//! sends.  A peer that compresses (the F in an FBB SID) is not
//! reached here; see usrv-9lw's notes.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use usrv::mail::fbb::proposal::{self, Proposal, ProposalFormat};
use usrv::mail::fbb::transfer;
use usrv::types::message;

mod support;
use support::*;

/// Run a scenario against `child`; when it fails, what noded logged
/// is part of the failure.
fn against(child: ChildGuard, scenario: impl FnOnce() -> Result<(), String>) {
    let outcome = scenario();
    sigterm(&child);
    let output = child.wait_exit(Duration::from_secs(10));
    let stderr = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if let Err(what) = outcome {
        panic!("{what}\n--- noded ---\n{stderr}");
    }
    assert!(output.status.success(), "noded exit status: {:?}\n{stderr}", output.status);
}

/// Read from `stream` until `needle` has arrived, dropping telnet
/// option negotiation on the way; what was read, as text.
fn expect(stream: &mut TcpStream, needle: &str, timeout: Duration) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let text = strip_telnet(&bytes);
        if text.contains(needle) {
            return Ok(text);
        }
        if Instant::now() >= deadline {
            return Err(format!("no {needle:?} within {timeout:?}; got: {text:?}"));
        }
        stream.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        match stream.read(&mut chunk) {
            Ok(0) => return Err(format!("closed before {needle:?}; got: {text:?}")),
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(format!("read: {e}")),
        }
    }
}

/// The text of a telnet stream: IAC sequences removed.
fn strip_telnet(bytes: &[u8]) -> String {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0xFF && i + 2 < bytes.len() + 1 {
            i += match bytes.get(i + 1) {
                Some(0xFB..=0xFE) => 3,
                Some(_) => 2,
                None => 1,
            };
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn say(stream: &mut TcpStream, line: &str) {
    stream.write_all(format!("{line}\r\n").as_bytes()).unwrap();
}

/// A user's session: the login, then each line answered with what
/// the caller waits for.
fn login(port: u16, call: &str) -> Result<TcpStream, String> {
    let mut telnet = connect(port, Duration::from_secs(10));
    expect(&mut telnet, "user: ", Duration::from_secs(5))?;
    say(&mut telnet, call);
    expect(&mut telnet, "N7LEM > ", Duration::from_secs(5))?;
    Ok(telnet)
}

fn noded_with_relay(
    dir: &std::path::Path,
    telnet_port: u16,
    relay_port: u16,
    smtp_port: u16,
) -> std::path::PathBuf {
    write_config(
        dir,
        &format!(
            r#"
station {{
    callsign "N7LEM"
    storage "{}"
}}
services {{
    telnet {{
        address tcp "127.0.0.1" {telnet_port}
    }}
    mail {{
        smtp {{
            address tcp "127.0.0.1" {smtp_port}
        }}
    }}
    relay {{
        address tcp "127.0.0.1" {relay_port}
    }}
}}
"#,
            dir.join("data").display()
        ),
    )
}

/// An FBB peer connects to the relay port, proposes one personal
/// message in FB framing, and sends its body; the user it is for
/// then lists and reads it over telnet.
#[test]
fn a_message_forwarded_by_an_fbb_peer_is_read_by_its_user_over_telnet() {
    let dir = tempfile::tempdir().unwrap();
    let [telnet_port, relay_port, smtp_port] = free_ports::<3>();
    let config = noded_with_relay(dir.path(), telnet_port, relay_port, smtp_port);
    let child = spawn_noded(&config);
    against(child, || {
        let mut peer = connect(relay_port, Duration::from_secs(10));
        say(&mut peer, "W1AW");
        expect(&mut peer, "Password :", Duration::from_secs(5))?;
        say(&mut peer, "anything");
        let greeting = expect(&mut peer, ">", Duration::from_secs(5))?;
        if !greeting.contains("[ubpq-") {
            return Err(format!("our SID first: {greeting:?}"));
        }
        say(&mut peer, "[LinBPQ-6.0.24-B2FWIHJM$]");

        let body = b"Hello K1ABC,\r\nthe peer sends its regards.\r\n";
        let framed = transfer::encode_binary_message("From the peer", body, 0, 250).unwrap();
        let proposal = Proposal {
            format: ProposalFormat::Binary,
            msg_type: message::Type::Personal,
            from: "W1AW".into(),
            to: "K1ABC".into(),
            at_bbs: "N7LEM".into(),
            bid: "1_W1AW".into(),
            size: body.len(),
            compressed_size: framed.len(),
        };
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
fn a_user_runs_the_node_and_bbs_commands_over_telnet() {
    let dir = tempfile::tempdir().unwrap();
    let [telnet_port, relay_port, smtp_port] = free_ports::<3>();
    let config = noded_with_relay(dir.path(), telnet_port, relay_port, smtp_port);
    let child = spawn_noded(&config);
    against(child, || {
        let mut alice = login(telnet_port, "K1ABC")?;
        say(&mut alice, "v");
        let version = expect(&mut alice, "N7LEM > ", Duration::from_secs(5))?;
        if !version.contains("ubpq 1.0") {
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
