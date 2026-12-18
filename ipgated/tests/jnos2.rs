// SPDX-License-Identifier: ISC

use std::time::Duration;

use testkit::axinetd::Axinetd;
use testkit::jnos2::{FTPUSERS, autoexec, jnos2_bin};
use testkit::packetd::{Bins, Packetd, Station};
use testkit::{SerialLine, log_dir, socket_at, spawn, write_file};

mod support;

const ADDRESSED: &str = "ifconfig kiss0 ipaddress 44.0.0.2\nifconfig kiss0 netmask 0xffffff00\n";

#[test]
#[ignore = "stands JNOS2 up and makes a TUN device in a user and network namespace: tools/interop.sh"]
fn ipgated_pings_jnos2_through_a_gateway_in_ax25_ui_frames() {
    let bin = jnos2_bin();
    let dir = log_dir();
    let bins = Bins::from_env();
    let (mut axinetd, modem) =
        Axinetd::serving().kiss_listen("link", 0).start(&bins, &dir.join("axinetd.log"));
    let kiss = axinetd.bound("channel.link", Duration::from_secs(10)).port();
    let line = SerialLine::to_port(kiss, Duration::from_secs(10));
    let jnos = dir.join("jnos");
    std::fs::create_dir_all(&jnos).unwrap();
    let device = line.slave().strip_prefix("/dev/").unwrap().display().to_string();
    write_file(&jnos, "autoexec.nos", &(autoexec(&[device], false) + ADDRESSED));
    write_file(&jnos, "ftpusers", FTPUSERS);
    let root = tempfile::Builder::new().prefix("jnos2-").tempdir_in("/tmp").unwrap();
    let at = root.path().join("r");
    std::os::unix::fs::symlink(&jnos, &at).unwrap();
    let _jnos = spawn(&bin, &["-d", at.to_str().unwrap()], &dir.join("jnos.log"));
    let sessions = socket_at(&dir, "sessions.sock");
    let station = Station::new("N7LEM", &modem).port("kiss", "link").sessions_at(&sessions);
    let _packetd = Packetd::start(&bins, &dir, "packetd", &station);
    let config = support::config(&sessions, "kiss", "KZ2X-7", &[]);
    let config = write_file(&dir, "ipgated.kdl", &config);
    let log = dir.join("ipgated.log");
    assert_eq!(support::ping(&config, &log, "44.128.0.0/16 via 44.0.0.2", "44.128.0.1"), (5, 5));
}
