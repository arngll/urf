// SPDX-License-Identifier: ISC

//! Tests that run the stationd program: that it checks its
//! configuration.
//!
//! Design: [session-daemon](/docs/Archive/session-daemon.md).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use stationd::sockets::Locked;
use testkit::{ChildGuard, write_file};

fn n7lem(sockets: &Path) -> String {
    format!(
        "station {{\n    id \"N7LEM\"\n    storage \"{}\"\n    sockets \"{}\"\n}}\n",
        sockets.with_file_name("data").display(),
        sockets.display()
    )
}

fn write_config(dir: &Path, contents: &str) -> std::path::PathBuf {
    write_file(dir, "station.kdl", contents)
}

fn spawn_stationd_with(flags: &[&str], config: &Path) -> ChildGuard {
    spawn(Path::new(env!("CARGO_BIN_EXE_stationd")), flags, config, &[])
}

fn spawn(stationd: &Path, flags: &[&str], config: &Path, env: &[(&str, &str)]) -> ChildGuard {
    let mut args = flags.to_vec();
    args.push(config.to_str().expect("a path in UTF-8"));
    testkit::process::spawn_publishing(stationd, &args, &config.with_extension("log"), env)
}

const DAEMONS: [&str; 8] =
    ["userd", "messagesd", "chatd", "webd", "timberwolf", "ipmodemd", "packetd", "aprsd"];
const HELPERS: [&str; 13] = [
    "telnet",
    "ssh",
    "sftp",
    "finger",
    "smtp",
    "pop3",
    "ftp",
    "relay",
    "ubbnode",
    "term",
    "rfmsgsfwd",
    "axpad",
    "wx",
];

struct Installed {
    dir: tempfile::TempDir,
    helpers: PathBuf,
}

impl Installed {
    fn in_one_directory() -> Self {
        Self::with_helpers_in("sbin")
    }

    fn with_helpers_in(directory: &str) -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let helpers = dir.path().join(directory);
        let installed = Self { dir, helpers };
        std::fs::create_dir_all(installed.daemons()).unwrap();
        std::fs::create_dir_all(&installed.helpers).unwrap();
        std::fs::hard_link(env!("CARGO_BIN_EXE_stationd"), installed.daemons().join("stationd"))
            .unwrap();
        for daemon in DAEMONS {
            executable(&installed.daemons().join(daemon));
        }
        for helper in HELPERS {
            executable(&installed.helper(helper));
        }
        installed
    }

    fn daemons(&self) -> PathBuf {
        self.dir.path().join("sbin")
    }

    fn helper(&self, name: &str) -> PathBuf {
        self.helpers.join(name)
    }

    fn check(&self, config: &Path) -> Output {
        self.check_with(config, &[])
    }

    fn check_with(&self, config: &Path, env: &[(&str, &str)]) -> Output {
        spawn(&self.daemons().join("stationd"), &["--check"], config, env)
            .wait_exit(Duration::from_secs(10))
    }

    fn programs(&self, daemons: &[(&str, &str)], helpers: &[(&str, &str)]) -> String {
        let line = |name: &str, path: PathBuf| format!("program {name}: {}\n", path.display());
        let daemons = daemons.iter().map(|(name, file)| line(name, self.daemons().join(file)));
        let helpers = helpers.iter().map(|(name, file)| line(name, self.helper(file)));
        daemons.chain(helpers).collect()
    }
}

fn executable(path: &Path) {
    std::fs::write(path, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

const SERVICES: [(&str, &str); 2] = [("userd", "userd"), ("messagesd", "messagesd")];

#[test]
fn check_says_what_the_daemon_would_run_and_exits() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        r#"
station {
    id "N7LEM"
    storage "/var/lib/urf"
    sockets "/run/urf"
}
"#,
    );

    let installed = Installed::in_one_directory();
    let output = installed.check(&config);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("station: N7LEM\ntnc: not attached\n{}", installed.programs(&SERVICES, &[]))
    );
}

#[test]
fn check_reports_the_work_factor_passwords_are_hashed_at() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        "station {\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n    password_hash {\n        memory_kib 65536\n        passes 3\n        lanes 4\n    }\n}\n",
    );

    let installed = Installed::in_one_directory();
    let output = installed.check(&config);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!(
            "station: N7LEM\ntnc: not attached\n\
             password_hash: memory_kib 65536, passes 3, lanes 4\n{}",
            installed.programs(&SERVICES, &[])
        )
    );
}

#[test]
fn check_neither_makes_nor_locks_the_sockets_directory() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = dir.path().join("sockets");
    let config = write_config(dir.path(), &n7lem(&sockets));

    let installed = Installed::in_one_directory();
    let output = installed.check(&config);
    assert_eq!(output.status.code(), Some(0));
    assert!(!sockets.exists());

    let _serving = Locked::open(&sockets).unwrap();
    let output = installed.check(&config);
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn stationd_does_not_start_while_another_serves_its_sockets_directory() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = dir.path().join("sockets");
    let config = write_config(dir.path(), &n7lem(&sockets));
    let _serving = Locked::open(&sockets).unwrap();
    let userd = write_file(&sockets, "userd.sock", "the other stationd's");

    let output = spawn_stationd_with(&[], &config).wait_exit(Duration::from_secs(10));
    assert_eq!(
        (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned()),
        (
            Some(1),
            format!(
                "Error: another stationd is serving the sockets directory {}\n",
                sockets.display()
            )
        )
    );
    assert_eq!(std::fs::read_to_string(&userd).unwrap(), "the other stationd's");
    assert_eq!(std::fs::read_dir(&sockets).unwrap().count(), 2);
}

#[test]
fn check_reports_a_bad_config_and_fails() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path(), "station {\n    locater \"FN20xx\"\n}\n");

    let output = spawn_stationd_with(&["--check"], &config).wait_exit(Duration::from_secs(5));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(r#"unknown key "locater" in station (did you mean "locator"?)"#),
        "{stderr}"
    );
}

#[test]
fn the_reference_config_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let examples = urf_config::reference::examples("station");
    assert_eq!(examples.len(), 1);
    let installed = Installed::in_one_directory();
    let wx = installed.helper("wx").display().to_string();
    let config = write_config(dir.path(), &examples[0].replace("/usr/local/bin/wx", &wx));

    let output = installed.check(&config);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let programs = installed.programs(
        &[("userd", "userd"), ("messagesd", "messagesd"), ("chatd", "chatd"), ("webd", "webd")],
        &[
            ("telnet", "telnet"),
            ("ssh", "ssh"),
            ("smtp", "smtp"),
            ("pop3", "pop3"),
            ("ftp", "ftp"),
            ("relay", "relay"),
            ("finger", "finger"),
            ("sftp", "sftp"),
            ("ubbnode", "ubbnode"),
            ("term", "term"),
            ("rfmsgsfwd", "rfmsgsfwd"),
            ("spawn WX", "wx"),
        ],
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        [
            "station: N7LEM",
            "netrom: N7LEM-3",
            "tnc: unix:/run/packetd/client.sock, configured at \
             unix:/run/packetd-control/control.sock, \
             calls handed over at unix:/run/packetd/descriptors.sock",
            "tls: self-signed certificate",
            "node: answers at N7LEM, LEM (NET/ROM)",
            "telnet: 127.0.0.1:8010",
            "ssh: [::]:8022",
            "http: [::]:8080, [::]:8443 (tls)",
            "finger: 127.0.0.1:79",
            "bbs: answers at N7LEM-1, LEMBBS (quality 200)",
            "smtp: 127.0.0.1:2525",
            "pop3: 127.0.0.1:1110",
            "ftp: 127.0.0.1:2121 (passive 50000-50100)",
            "abtp: answers at N7LEM-3",
            "forward: VK2DOT every 10m by ABTP at VK2DOT-3 over AX.25 port vhf0",
            "forward: W1AW every 1h by FBB over NET/ROM",
            "chat: answers at N7LEM-2, LEMCHT (quality 255)",
            "relay: 127.0.0.1:8772",
            &format!("spawn WX: {wx} --raw, attach pty, answers at N7LEM-4"),
            "aprs: at unix:/run/aprsd/aprs.sock",
            &programs,
        ]
        .join("\n")
    );
}

const KZ2X: &str = "station: KZ2X\n\
                    netrom: KZ2X-3\n\
                    netrom route KA5D-7: on port inet, quality 200, inp3\n\
                    netrom route HB1BBS: on port inet, quality 200\n\
                    netrom route KY2D: on port inet, quality 200\n\
                    netrom route N3HYM: on port inet, quality 200\n\
                    netrom route KW1U: on port inet, quality 200, inp3\n\
                    rose: KZ2X at 2403110100\n\
                    rose route 2403110: via KA5D-7 on port inet\n\
                    arngll: KZ2X\n\
                    tnc: unix:/run/packetd/client.sock, configured at \
                    unix:/run/packetd-control/control.sock, \
             calls handed over at unix:/run/packetd/descriptors.sock\n\
                    starts modem: timberwolf /etc/urf/timberwolf.kdl\n\
                    starts ipmodemd: ipmodemd /etc/urf/ipmodemd.kdl\n\
                    starts packetd: packetd /etc/urf/packetd.kdl\n\
                    starts aprsd: aprsd /etc/urf/aprsd.kdl\n\
                    tls: self-signed certificate\n\
                    node: answers at KZ2X, KZNODE (NET/ROM)\n\
                    telnet: [::]:23, [::]:992 (tls)\n\
                    ssh: [::]:22\n\
                    http: 127.0.0.1:8080\n\
                    finger: [::]:79\n\
                    convers: answers at KZ2X-7, KZCONV (quality 180)\n\
                    spawn TIP: /usr/local/libexec/urf/axpad, attach pty, answers at KZ2X-1, KZPAD (quality 235)\n\
                    beacon ID: to ID as KZ2X-1 on port vhf0 every 30m\n\
                    beacon BEACON: to BEACON via BROCK on port vhf0 every 1h\n\
                    aprs: at unix:/run/aprsd/aprs.sock\n\
                    ttylink: answers at KZ2X-4; KZ2X takes 2 calls over SSH on [::]:9030\n";

const KZ2X_STATION: &str = include_str!("../../docs/stationd/stations/kz2x/station.kdl");
const KZ2X_HELPERS: &str = "/usr/local/libexec/urf";

fn check_of_kz2x(installed: &Installed) -> (Option<i32>, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let helpers = installed.helpers.display().to_string();
    let config = write_config(dir.path(), &KZ2X_STATION.replace(KZ2X_HELPERS, &helpers));
    let output = installed.check(&config);
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

fn said_of_kz2x(installed: &Installed) -> String {
    let programs = installed.programs(
        &[
            ("modem", "timberwolf"),
            ("ipmodemd", "ipmodemd"),
            ("packetd", "packetd"),
            ("userd", "userd"),
            ("messagesd", "messagesd"),
            ("chatd", "chatd"),
            ("webd", "webd"),
            ("aprsd", "aprsd"),
        ],
        &[
            ("telnet", "telnet"),
            ("ssh", "ssh"),
            ("finger", "finger"),
            ("sftp", "sftp"),
            ("ubbnode", "ubbnode"),
            ("term", "term"),
            ("spawn TIP", "axpad"),
        ],
    );
    KZ2X.replace(KZ2X_HELPERS, &installed.helpers.display().to_string()) + &programs
}

#[test]
fn check_says_what_kz2x_would_run_with_its_helpers_in_the_directory_it_names() {
    let installed = Installed::with_helpers_in("libexec/urf");
    assert_eq!(check_of_kz2x(&installed), (Some(0), said_of_kz2x(&installed), String::new()));
}

#[test]
fn check_refuses_a_station_whose_helper_is_missing_and_names_the_path() {
    let installed = Installed::with_helpers_in("libexec/urf");
    let ubbnode = installed.helper("ubbnode");
    std::fs::remove_file(&ubbnode).unwrap();
    let refused = format!(
        "Error: the station would start programs that cannot be run:\n  \
         ubbnode: {}: No such file or directory (os error 2)\n",
        ubbnode.display()
    );
    assert_eq!(check_of_kz2x(&installed), (Some(1), said_of_kz2x(&installed), refused));
}

#[test]
fn check_refuses_a_station_whose_helper_is_not_executable_and_names_the_path() {
    let installed = Installed::with_helpers_in("libexec/urf");
    let term = installed.helper("term");
    std::fs::set_permissions(&term, std::fs::Permissions::from_mode(0o644)).unwrap();
    let refused = format!(
        "Error: the station would start programs that cannot be run:\n  \
         term: {}: Permission denied (os error 13)\n",
        term.display()
    );
    assert_eq!(check_of_kz2x(&installed), (Some(1), said_of_kz2x(&installed), refused));
}

#[test]
fn check_says_which_path_it_searched_for_a_spawn_services_program_that_is_only_a_name() {
    let installed = Installed::in_one_directory();
    let path = format!("/nonexistent:{}", installed.helpers.display());
    let of = |program: &str| {
        let dir = tempfile::tempdir().unwrap();
        let config = write_config(dir.path(), &station(&running(program, "socket"), DESCRIPTORS));
        let output = installed.check_with(&config, &[("PATH", &path)]);
        let stdout = String::from_utf8(output.stdout).unwrap();
        let (_, spawned) = stdout.split_at(stdout.find("program spawn WX: ").unwrap());
        (output.status.code(), spawned.to_owned(), String::from_utf8(output.stderr).unwrap())
    };
    assert_eq!(
        of("wx"),
        (Some(0), format!("program spawn WX: wx\nPATH searched: {path}\n"), String::new())
    );
    assert_eq!(
        of("nonesuch"),
        (
            Some(1),
            format!("program spawn WX: nonesuch\nPATH searched: {path}\n"),
            format!(
                "Error: the station would start programs that cannot be run:\n  \
                 spawn WX: nonesuch: not found in PATH, which is {path}\n"
            )
        )
    );
}

fn station(services: &str, tnc: &str) -> String {
    format!(
        "station {{\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n}}\n{services}tnc {{\n    \
         control unix \"/run/packetd-control/control.sock\"\n    \
         address unix \"/run/packetd/client.sock\"\n{tnc}}}\n"
    )
}

fn check_of(services: &str, tnc: &str) -> (Option<i32>, String) {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path(), &station(services, tnc));
    let output = Installed::in_one_directory().check(&config);
    (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned())
}

const DESCRIPTORS: &str = "    descriptors unix \"/run/packetd/descriptors.sock\"\n";

fn running(program: &str, attach: &str) -> String {
    format!(
        "services {{\n    spawn \"WX\" {{\n        command \"{program}\"\n        \
         address ax25 \"N7LEM\"\n        attach \"{attach}\"\n    }}\n}}\n"
    )
}

#[test]
fn stationd_refuses_a_tnc_without_packetds_descriptor_socket_when_a_program_answers_calls() {
    let missing = (Some(1), "Error: missing required parameter: tnc.descriptors\n".to_owned());
    let of_sh = |attach| running("/bin/sh", attach);
    for services in ["".to_owned(), of_sh("pty"), of_sh("socket"), of_sh("tty")] {
        assert_eq!(check_of(&services, ""), missing, "{services}");
        assert_eq!(check_of(&services, DESCRIPTORS), (Some(0), String::new()), "{services}");
    }
}

#[test]
fn stationd_refuses_a_spawn_service_that_does_not_say_how_its_program_is_attached() {
    let services = "services {\n    spawn \"WX\" {\n        command \"/usr/local/bin/wx\"\n        \
                    address ax25 \"N7LEM\"\n    }\n}\n";
    assert_eq!(
        check_of(services, DESCRIPTORS),
        (
            Some(1),
            "Error: Failed to parse config: missing required parameter: \
             attach in spawn \"WX\" (\"tty\", \"pty\" or \"socket\")\n"
                .to_owned()
        )
    );
}

#[test]
fn a_station_whose_only_address_is_the_ttylink_port_needs_no_descriptor_socket() {
    let ttylink = "ttylink {\n    address ax25 \"N7LEM\"\n    operator {\n        \
                   address tcp \"127.0.0.1\" 9030\n        callsign \"N7LEM\"\n        slots 1\n    }\n}\n";
    assert_eq!(check_of(ttylink, ""), (Some(0), String::new()));
}

#[test]
fn check_says_which_flexnet_neighbors_are_relaxed() {
    let dir = tempfile::tempdir().unwrap();
    let flexnet = "flexnet {\n    id \"N7LEM-3\"\n    \
                   neighbor \"VK2DOT\" port=\"vhf0\" relaxed=#true\n    \
                   neighbor \"G8BPQ\" port=\"udp0\" passive=#true relaxed=#true\n}\n";
    let config = write_config(dir.path(), &station(flexnet, DESCRIPTORS));
    let output = Installed::in_one_directory().check(&config);
    assert_eq!(output.status.code(), Some(0));
    let said = String::from_utf8(output.stdout).unwrap();
    let said: Vec<&str> = said.lines().skip(2).take(2).collect();
    assert_eq!(
        said,
        [
            "flexnet neighbor G8BPQ: on port udp0, passive, relaxed",
            "flexnet neighbor VK2DOT: on port vhf0, relaxed",
        ]
    );
}

#[test]
fn check_says_what_the_flexnet_node_is_and_who_its_neighbors_are() {
    let dir = tempfile::tempdir().unwrap();
    let flexnet = "flexnet {\n    id \"N7LEM-3\"\n    highest_ssid 9\n    neighbor \"VK2DOT\" port=\"vhf0\"\n    \
                   neighbor \"G8BPQ\" port=\"udp0\" passive=#true\n}\n";
    let config = write_config(dir.path(), &station(flexnet, DESCRIPTORS));
    let output = Installed::in_one_directory().check(&config);
    assert_eq!(output.status.code(), Some(0));
    let said = String::from_utf8(output.stdout).unwrap();
    let said: Vec<&str> = said.lines().take(4).collect();
    assert_eq!(
        said,
        [
            "station: N7LEM",
            "flexnet: N7LEM 3-9",
            "flexnet neighbor G8BPQ: on port udp0, passive",
            "flexnet neighbor VK2DOT: on port vhf0",
        ]
    );
}
