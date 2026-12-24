// SPDX-License-Identifier: ISC

use std::process::Command;

#[test]
fn lsockemud_refuses_a_configuration_naming_an_interface_the_kernel_has() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("lsockemud.kdl");
    let text = r#"daemon { address unix "/run/packetd/sessions.sock"; }
interface "lo" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
"#;
    std::fs::write(&config, text).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lsockemud"))
        .arg("--check")
        .arg(&config)
        .output()
        .expect("lsockemud runs");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "Error: the kernel has an interface named lo, which the configuration also gives \
         lsockemud; librax25 asks the kernel first, so programs would never reach lsockemud's\n"
    );
}

#[test]
fn check_prints_what_lsockemud_would_serve_and_the_neighbors_with_their_options() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("lsockemud.kdl");
    let text = r#"daemon {
    address unix "/run/packetd/sessions.sock"
    control unix "/run/packetd-control/control.sock"
}
socket "/run/lsockemud/lsockemud.sock"
interface "axcheck0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
interface "nrcheck0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
user 1000 "KZ2X"
neighbor "KZ2Y-5" { options { drop-first-datagram-octet; }; }
neighbor "KZ2Z"
"#;
    std::fs::write(&config, text).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lsockemud"))
        .arg("--check")
        .arg(&config)
        .output()
        .expect("lsockemud runs");
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert_eq!(output.status.code(), Some(0));
    let expected = "daemon: unix:/run/packetd/sessions.sock, \
                    routes changed at unix:/run/packetd-control/control.sock\n\
                    socket: /run/lsockemud/lsockemud.sock\n\
                    interface axcheck0 0x41580000: ax25 KZ2X-1 on vhf\n\
                    interface nrcheck0 0x41580001: netrom KZ2X-2 alias KZNODE\n\
                    user 1000 KZ2X\n\
                    neighbor KZ2Y-5 drop-first-datagram-octet\n\
                    neighbor KZ2Z\n";
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
}
