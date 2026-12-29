// SPDX-License-Identifier: ISC

use std::io::ErrorKind;
use std::net::{Ipv4Addr, TcpStream, UdpSocket};
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

use testkit::process::spawn_publishing;

fn check(config: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ipmodemd")).args(["--check", config]).output().unwrap()
}

#[test]
fn check_says_what_the_file_holds_and_exits_without_binding_or_looking_up_a_name() {
    let taken = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("ipmodemd.kdl");
    std::fs::write(
        &config,
        format!(
            "listen unix \"/run/urf/ipmodemd/ipmodemd.sock\"\n\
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
                "listen: unix:/run/urf/ipmodemd/ipmodemd.sock\n\
                 mtu: 500\n\
                 socket udp0: udp 127.0.0.1:{port}\n\
                 channel inet route KW1U-7: udp to kw1u.invalid:10093 from udp0\n"
            ),
            ""
        )
    );
}

#[test]
fn check_says_what_kz2x_would_carry_and_where() {
    let output =
        check(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/stationd/stations/kz2x/ipmodemd.kdl"));
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stdout).as_ref()),
        (
            Some(0),
            "listen: unix:/run/ipmodemd/ipmodemd.sock\n\
             mtu: 500\n\
             socket udp0: udp *:10093\n\
             socket udp1: udp 127.0.0.1:10094\n\
             channel inet broadcast: NODES QST\n\
             channel inet route KA5D-7: udp to 192.0.2.1:10093 from udp0\n\
             channel inet route HB1BBS: udp to 192.0.2.3:10093 from udp0\n\
             channel inet route KY2D: udp to 192.0.2.4:10093 from udp0\n\
             channel inet route N3HYM: udp to 192.0.2.5:10093 from udp0\n\
             channel inet route KW1U: tcp connect to 192.0.2.2:10093\n\
             channel loopback route KZ2X: udp to 127.0.0.1:10094 from udp1\n"
        ),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn check_names_what_it_refuses_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("ipmodemd.kdl");
    std::fs::write(&config, "listen unix \"/run/ipmodemd.sock\"\n").unwrap();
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

#[test]
fn the_port_file_names_each_socket_of_the_file_and_the_port_it_was_given() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("ipmodemd.kdl");
    let modem = dir.path().join("ipmodemd.sock");
    std::fs::write(
        &config,
        format!(
            "listen unix \"{}\"\n\
             socket \"udp0\" bind udp \"127.0.0.1\" 0\n\
             socket \"tcp0\" bind tcp \"127.0.0.1\" 0\n\
             channel \"inet\" {{\n    \
             route \"kw1u\" udp \"udp0\" \"192.0.2.1\" 10093\n    \
             route \"*\" tcp listen \"tcp0\" \"*\"\n}}\n",
            modem.display()
        ),
    )
    .unwrap();
    let program = Path::new(env!("CARGO_BIN_EXE_ipmodemd"));
    let log = dir.path().join("ipmodemd.log");
    let mut ipmodemd = spawn_publishing(program, &[config.to_str().unwrap()], &log, &[]);

    let udp0 = ipmodemd.bound("socket.udp0", Duration::from_secs(10));
    assert_eq!(udp0.ip(), Ipv4Addr::LOCALHOST);
    assert_eq!(UdpSocket::bind(udp0).unwrap_err().kind(), ErrorKind::AddrInUse);
    let tcp0 = ipmodemd.bound("socket.tcp0", Duration::from_secs(10));
    assert_eq!(tcp0.ip(), Ipv4Addr::LOCALHOST);
    TcpStream::connect(tcp0).unwrap();
}

#[test]
fn a_socket_named_modem_and_the_modem_interface_have_names_of_their_own_in_the_port_file() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("ipmodemd.kdl");
    std::fs::write(
        &config,
        "listen tcp \"127.0.0.1\" 0\n\
         socket \"modem\" bind udp \"127.0.0.1\" 0\n\
         channel \"inet\" {\n    route \"kw1u\" udp \"modem\" \"192.0.2.1\" 10093\n}\n",
    )
    .unwrap();
    let program = Path::new(env!("CARGO_BIN_EXE_ipmodemd"));
    let log = dir.path().join("ipmodemd.log");
    let mut ipmodemd = spawn_publishing(program, &[config.to_str().unwrap()], &log, &[]);

    let socket = ipmodemd.bound("socket.modem", Duration::from_secs(10));
    assert_eq!(UdpSocket::bind(socket).unwrap_err().kind(), ErrorKind::AddrInUse);
    let modem = ipmodemd.bound("modem", Duration::from_secs(10));
    TcpStream::connect(modem).unwrap();
    assert_eq!(
        std::fs::read_to_string(log.with_extension("ports")).unwrap(),
        format!(
            "[{{\"service\":\"socket.modem\",\"address\":\"127.0.0.1:{}\"}},\
             {{\"service\":\"modem\",\"address\":\"127.0.0.1:{}\"}}]\n",
            socket.port(),
            modem.port()
        )
    );
}
