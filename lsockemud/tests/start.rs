// SPDX-License-Identifier: ISC

use std::process::{Command, Output, Stdio};

use urf::service::testing::Stationd;

fn lsockemud() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lsockemud"));
    command.env("RUST_LOG", "off");
    command
}

fn started_with(stanza: &str) -> Output {
    let mut command = lsockemud();
    let packetd = "unix:/run/packetd/sessions.sock".parse().unwrap();
    let _stationd = Stationd::starting(&mut command, stanza, packetd);
    command.output().expect("lsockemud runs")
}

#[test]
fn lsockemud_refuses_a_configuration_naming_an_interface_the_kernel_has() {
    let output = started_with(
        r#"lsockemud {
    control unix "/run/packetd-control/control.sock"
    interface "lo" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
}
"#,
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "Error: the kernel has an interface named lo, which the configuration also gives \
         lsockemud; librax25 asks the kernel first, so programs would never reach lsockemud's\n"
    );
}

#[test]
fn lsockemud_run_without_what_stationd_gives_it_says_that_stationd_starts_it() {
    for arguments in [&[][..], &["/etc/urf/lsockemud.kdl"], &["--check"]] {
        let output =
            lsockemud().args(arguments).stdin(Stdio::null()).output().expect("lsockemud runs");
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
        let said = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            said.lines().next(),
            Some(
                "Error: lsockemud is a service that stationd starts, for a configuration with an \
                 lsockemud stanza"
            )
        );
    }
}
