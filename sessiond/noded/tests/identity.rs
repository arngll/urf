// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Design: [authentication](/docs/design/authentication.md).

use std::time::Duration;

mod support;
use support::*;

fn noded_config(
    dir: &std::path::Path,
    daemon: &Daemon,
    telnet_port: u16,
    pop3_port: u16,
) -> std::path::PathBuf {
    write_config(
        dir,
        &format!(
            r#"
station {{
    callsign "N7LEM"
    sysop_password "s3cret"
    storage "{}"
}}
{}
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
            dir.join("data").display(),
            daemon.section()
        ),
    )
}

#[test]
fn the_sysop_and_a_user_authenticate_against_the_identity_database() {
    let dir = tempfile::tempdir().unwrap();
    let [telnet_port, pop3_port] = free_ports();
    let daemon = Daemon::start(dir.path());
    let noded = spawn_noded(&noded_config(dir.path(), &daemon, telnet_port, pop3_port));

    against(vec![daemon.child, noded], || {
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
    assert!(
        dir.path().join("data").join("identity.db").exists(),
        "the identity database is a file beside the others"
    );
}
