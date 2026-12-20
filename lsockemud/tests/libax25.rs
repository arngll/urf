// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use testkit::packetd::{Bins, Ether, Packetd, Station};
use testkit::process::{env_path, spawn_with};
use testkit::{log_dir, socket_at, write_file};

const INTERFACES: &str = r#"interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
interface "ax1" { ax25 { port "hf"; id "KZ2X-3"; }; }
interface "ax2" { ax25 { port "uhf"; id "KZ2X-5"; }; }
"#;

const AXPORTS: &str = "vhf KZ2X-1 1200 255 2 VHF\n\
                       hf KZ2X-3 300 128 1 HF\n\
                       uhf KZ2X-5 9600 255 7 UHF\n";

const PATIENCE: Duration = Duration::from_secs(10);

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_loads_the_axports_ports_whose_interfaces_lsockemud_serves_up_from_packetd() {
    let libax25 = env_path("LIBAX25_PREFIX");
    let bins = Bins::from_env();
    let dir = log_dir();
    let ether = Ether::start(&bins, &dir, &["2m", "40m"]);
    let station = Station::new("KZ2X", &ether.at).port("vhf", "2m").port("hf", "40m");
    let packetd = Packetd::start(&bins, &dir, "kz2x", &station);

    let socket = socket_at(&dir, "lsockemud.sock");
    let config = format!(
        "daemon {{ address url \"{}\"; }}\nsocket \"{}\"\n{INTERFACES}",
        packetd.sessions.url(),
        socket.display()
    );
    let config = write_file(&dir, "lsockemud.kdl", &config);
    let lsockemud = spawn_with(
        Path::new(env!("CARGO_BIN_EXE_lsockemud")),
        &[config.to_str().unwrap()],
        &dir.join("lsockemud.log"),
        &[("RUST_LOG", "lsockemud=debug")],
    );
    lsockemud.says("lsockemud up", PATIENCE);
    lsockemud.says("packetd attached", PATIENCE);

    let etc_ax25 = libax25.join("etc/ax25");
    std::fs::create_dir_all(&etc_ax25).unwrap();
    std::fs::write(etc_ax25.join("axports"), AXPORTS).unwrap();
    let output = Command::new(compiled(&libax25, &dir))
        .env(rax25_wire::SOCKET_VARIABLE, &socket)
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
    let target_tmpdir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let librax25 = urf::test_util::cargo::build(target_tmpdir, &["--package", "librax25", "--lib"]);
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
