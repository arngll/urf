// SPDX-License-Identifier: ISC

use std::process::{Command, Output};

fn check(config: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_axinetd")).args(["--check", config]).output().unwrap()
}

#[test]
fn check_says_what_the_file_holds_and_exits_without_binding_or_looking_up_a_name() {
    let taken = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("axinetd.kdl");
    std::fs::write(
        &config,
        format!(
            "listen unix \"/run/urf/axinetd/axinetd.sock\"\n\
             socket \"udp0\" bind udp \"127.0.0.1\" {port}\n\
             channel \"inet\" {{\n    route \"kw1u-7\" udp \"udp0\" \"kw1u.invalid\" 10093\n}}\n"
        ),
    )
    .unwrap();
    let output = check(config.to_str().unwrap());
    assert_eq!(
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).as_ref()
        ),
        (
            Some(0),
            format!(
                "listen: unix:/run/urf/axinetd/axinetd.sock\n\
                 mtu: 500\n\
                 socket udp0: udp 127.0.0.1:{port}\n\
                 channel inet route KW1U-7: udp to kw1u.invalid:10093 from udp0\n"
            ),
            ""
        )
    );
}

#[test]
fn check_names_what_it_refuses_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("axinetd.kdl");
    std::fs::write(&config, "listen unix \"/run/axinetd.sock\"\n").unwrap();
    let output = check(config.to_str().unwrap());
    assert_eq!(
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).as_ref(),
            String::from_utf8_lossy(&output.stderr).into_owned()
        ),
        (
            Some(1),
            "",
            format!("Error: parsing {}\n\nCaused by:\n    missing channel\n", config.display())
        )
    );
}
