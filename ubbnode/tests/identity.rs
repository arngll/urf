// SPDX-License-Identifier: ISC

//! Design: [authentication](/docs/stationd/design/authentication.md).

use std::time::Duration;

mod support;
use support::*;

fn ubbnode_config(dir: &std::path::Path, daemon: &Daemon) -> std::path::PathBuf {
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
        pop3 {{
            address tcp "127.0.0.1" 0
        }}
    }}
}}
"#,
            station(&dir.join("data")),
            daemon.section()
        ),
    )
}

#[test]
#[ignore = "urf-5l8.10: telnet reaches ubbnode once stationd spawns it per session"]
fn the_sysop_and_a_user_authenticate_against_the_identity_database() {
    let dir = scratch_dir();
    let daemon = Daemon::start(dir.path());
    add_sysop(&dir.path().join("data"), "N7LEM", "s3cret");
    let ubbnode = spawn_ubbnode(&ubbnode_config(dir.path(), &daemon));
    let telnet_port = daemon.child.bound("TELNET", Duration::from_secs(10)).port();
    let pop3_port = ubbnode.bound("POP3", Duration::from_secs(10)).port();

    against(vec![daemon.child, ubbnode], || {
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
        expect(&mut pop3, "+OK N7LEM ubb POP3 server ready", Duration::from_secs(5))?;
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
