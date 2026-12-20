// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};
use std::process::Command;

mod support;

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_loads_the_axports_ports_whose_interfaces_lsockemud_serves_up_from_packetd() {
    let near = support::Lsockemud::start();

    let output = Command::new(compiled(&near.libax25, &near.dir))
        .env(rax25_wire::SOCKET_VARIABLE, &near.socket)
        .output()
        .expect("the program starts");
    assert!(
        output.status.success(),
        "{}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "ax25_config_load_ports: 2\nvhf KZ2X-1 ax0\nhf KZ2X-3 ax1\n"
    );
}

fn compiled(libax25: &Path, dir: &Path) -> PathBuf {
    let librax25 = support::librax25();
    let executable = dir.join("ports");
    let mut cc = Command::new("cc");
    cc.args(["-std=c11", "-D_GNU_SOURCE", "-Wall", "-Wextra", "-Werror"]);
    cc.arg("-I").arg(libax25.join("include")).arg("-o").arg(&executable);
    cc.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/c/ports.c"));
    for library in [libax25.join("lib"), librax25] {
        cc.arg("-L").arg(&library).arg(format!("-Wl,-rpath,{}", library.display()));
    }
    cc.args(["-lax25", "-lrax25"]);
    let output = cc.output().expect("cc runs");
    assert!(output.status.success(), "cc ports.c: {}", String::from_utf8_lossy(&output.stderr));
    executable
}
