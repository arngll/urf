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
