// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Design: [session-daemon](/docs/design/session-daemon.md), phase 3.

use std::time::Duration;

mod support;
use support::*;

fn usrv_config(dir: &std::path::Path, socket: &std::path::Path) -> std::path::PathBuf {
    write_config(
        &dir.join("usrv"),
        &format!(
            r#"
station {{
    callsign "N7LEM"
    sysop_password "s3cret"
    storage "{}"
}}
daemon {{
    address unix "{}"
}}
"#,
            dir.join("usrv/data").display(),
            socket.display()
        ),
    )
}

fn noded_config(
    dir: &std::path::Path,
    socket: &std::path::Path,
    telnet_port: u16,
    pop3_port: u16,
) -> std::path::PathBuf {
    write_config(
        &dir.join("noded"),
        &format!(
            r#"
station {{
    callsign "N7LEM"
    storage "{}"
}}
daemon {{
    address unix "{}"
}}
services {{
    telnet {{
        address tcp "127.0.0.1" {telnet_port}
    }}
    mail {{
        pop3 {{
            address tcp "127.0.0.1" {pop3_port}
        }}
    }}
}}
"#,
            dir.join("noded/data").display(),
            socket.display()
        ),
    )
}

#[test]
#[ignore]
fn noded_authenticates_through_the_session_daemon() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("usrv")).unwrap();
    std::fs::create_dir_all(dir.path().join("noded")).unwrap();
    let socket = dir.path().join("usrv.sock");
    let [telnet_port, pop3_port] = free_ports();

    let usrv = spawn_usrv(&usrv_config(dir.path(), &socket));
    wait_for_path(&socket, Duration::from_secs(10));
    let noded = spawn_noded(&noded_config(dir.path(), &socket, telnet_port, pop3_port));

    against(vec![usrv, noded], || {
        let mut sysop = connect(telnet_port, Duration::from_secs(10));
        expect(&mut sysop, "user: ", Duration::from_secs(5))?;
        say(&mut sysop, "N7LEM");
        expect(&mut sysop, "password: ", Duration::from_secs(5))?;
        say(&mut sysop, "s3cret");
        expect(&mut sysop, "N7LEM > ", Duration::from_secs(5))?;
        say(&mut sysop, "bbs");
        expect(&mut sysop, "Welcome to the BBS, N7LEM [Sysop].", Duration::from_secs(5))?;
        say(&mut sysop, "b");
        say(&mut sysop, "b");

        let mut user = login(telnet_port, "K1ABC")?;
        say(&mut user, "bbs");
        expect(&mut user, "Welcome to the BBS, K1ABC.", Duration::from_secs(5))?;
        say(&mut user, "pa hunter2");
        expect(&mut user, "Password updated.", Duration::from_secs(5))?;
        say(&mut user, "b");
        say(&mut user, "b");

        let mut pop3 = connect(pop3_port, Duration::from_secs(10));
        expect(&mut pop3, "+OK N7LEM ubpq POP3 server ready", Duration::from_secs(5))?;
        say(&mut pop3, "USER K1ABC");
        expect(&mut pop3, "+OK User K1ABC accepted", Duration::from_secs(5))?;
        say(&mut pop3, "PASS hunter2");
        expect(&mut pop3, "+OK", Duration::from_secs(5))?;
        say(&mut pop3, "QUIT");

        let mut wrong = connect(pop3_port, Duration::from_secs(10));
        expect(&mut wrong, "+OK", Duration::from_secs(5))?;
        say(&mut wrong, "USER K1ABC");
        expect(&mut wrong, "+OK", Duration::from_secs(5))?;
        say(&mut wrong, "PASS nope");
        expect(&mut wrong, "-ERR", Duration::from_secs(5))?;
        Ok(())
    });
}
