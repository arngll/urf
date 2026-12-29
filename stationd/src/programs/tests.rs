// SPDX-License-Identifier: ISC

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;

use super::*;

fn programs_of(kdl: &str) -> Vec<Listed> {
    let sc = urf_config::parse_kdl_station_config(kdl).unwrap().into_config();
    let destinations = Destinations::from_config(&sc).unwrap();
    let daemons = Daemons::try_from(PathBuf::from("/usr/local/sbin")).unwrap();
    let helpers = sc.helpers(&daemons);
    listed(&sc, &destinations, &daemons, &helpers, Path::new("/etc/urf/station.kdl")).unwrap()
}

fn lines(kdl: &str) -> Vec<String> {
    programs_of(kdl).iter().map(ToString::to_string).collect()
}

const EVERYTHING_BUT_THE_STATION: &str = r#"
tnc {
    control unix "/run/packetd-control/control.sock"
    address unix "/run/packetd/sessions.sock"
    descriptors unix "/run/packetd/descriptors.sock"
}
programs {
    modem "/opt/tw/timberwolf" "/etc/urf/timberwolf.kdl"
    axinetd "axinetd" "/etc/urf/inet.kdl"
    axinetd "axinetd" "/etc/urf/lan.kdl"
    packetd "packetd" "/etc/urf/packetd.kdl"
    aprsd "aprsd" "/etc/urf/aprsd.kdl"
}
lsockemud { user 1000 "KZ2X"; }
services {
    telnet { address tcp "127.0.0.1" 23; address tcp "::1" 23; }
    ssh { address tcp "127.0.0.1" 22; }
    http { address tcp "127.0.0.1" 80; }
    finger { address tcp "127.0.0.1" 79; }
    chat {}
    bbs {
        smtp { address tcp "127.0.0.1" 25; }
        forward_remote { id "W1AW"; }
    }
    spawn "TIP" {
        command "/opt/pad/pad" "--raw"
        address ax25 "KZ2X-1"
        attach "pty"
    }
}
"#;

#[test]
fn daemons_are_beside_stationd_and_helpers_are_in_the_directory_libexec_names() {
    let station = r#"station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf"; libexec "/usr/local/libexec/urf"; }"#;
    assert_eq!(
        lines(&format!("{station}{EVERYTHING_BUT_THE_STATION}")),
        [
            "modem: /opt/tw/timberwolf",
            "axinetd: /usr/local/sbin/axinetd",
            "packetd: /usr/local/sbin/packetd",
            "userd: /usr/local/sbin/userd",
            "messagesd: /usr/local/sbin/messagesd",
            "chatd: /usr/local/sbin/chatd",
            "webd: /usr/local/sbin/webd",
            "aprsd: /usr/local/sbin/aprsd",
            "lsockemud: /usr/local/sbin/lsockemud",
            "telnet: /usr/local/libexec/urf/telnet",
            "ssh: /usr/local/libexec/urf/ssh",
            "smtp: /usr/local/libexec/urf/smtp",
            "finger: /usr/local/libexec/urf/finger",
            "sftp: /usr/local/libexec/urf/sftp",
            "ubbnode: /usr/local/libexec/urf/ubbnode",
            "term: /usr/local/libexec/urf/term",
            "rfmsgsfwd: /usr/local/libexec/urf/rfmsgsfwd",
            "spawn TIP: /opt/pad/pad",
        ]
    );
}

#[test]
fn without_libexec_daemons_and_helpers_are_all_beside_stationd() {
    let station = r#"station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf"; }"#;
    assert_eq!(
        lines(&format!("{station}{EVERYTHING_BUT_THE_STATION}")),
        [
            "modem: /opt/tw/timberwolf",
            "axinetd: /usr/local/sbin/axinetd",
            "packetd: /usr/local/sbin/packetd",
            "userd: /usr/local/sbin/userd",
            "messagesd: /usr/local/sbin/messagesd",
            "chatd: /usr/local/sbin/chatd",
            "webd: /usr/local/sbin/webd",
            "aprsd: /usr/local/sbin/aprsd",
            "lsockemud: /usr/local/sbin/lsockemud",
            "telnet: /usr/local/sbin/telnet",
            "ssh: /usr/local/sbin/ssh",
            "smtp: /usr/local/sbin/smtp",
            "finger: /usr/local/sbin/finger",
            "sftp: /usr/local/sbin/sftp",
            "ubbnode: /usr/local/sbin/ubbnode",
            "term: /usr/local/sbin/term",
            "rfmsgsfwd: /usr/local/sbin/rfmsgsfwd",
            "spawn TIP: /opt/pad/pad",
        ]
    );
}

#[test]
fn a_helper_that_nothing_would_start_is_not_listed() {
    let station = r#"station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf"; }"#;
    assert_eq!(
        lines(station),
        ["userd: /usr/local/sbin/userd", "messagesd: /usr/local/sbin/messagesd"]
    );
    let spawn = r#"
services {
    spawn "WX" {
        command "/usr/local/bin/wx"
        address tcp "127.0.0.1" 8011
        attach "socket"
    }
}
"#;
    assert_eq!(
        lines(&format!("{station}{spawn}")),
        [
            "userd: /usr/local/sbin/userd",
            "messagesd: /usr/local/sbin/messagesd",
            "telnet: /usr/local/sbin/telnet",
            "spawn WX: /usr/local/bin/wx",
        ]
    );
}

const WITH_TELNET: &str = r#"
station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf"; libexec "/usr/local/libexec/urf"; }
services { telnet { address tcp "127.0.0.1" 23; }; }
"#;

fn refused_for(path: &str, why: io::ErrorKind) -> Result<(), String> {
    let executable =
        |program: &Path| if program == Path::new(path) { Err(why.into()) } else { Ok(()) };
    runnable(&programs_of(WITH_TELNET), executable).map_err(|e| e.to_string())
}

#[test]
fn a_station_all_of_whose_programs_can_be_run_is_not_refused() {
    assert_eq!(runnable(&programs_of(WITH_TELNET), |_| Ok(())), Ok(()));
}

#[test]
fn a_station_with_a_missing_helper_is_refused_and_the_path_is_named() {
    assert_eq!(
        refused_for("/usr/local/libexec/urf/ubbnode", io::ErrorKind::NotFound),
        Err("the station would start programs that cannot be run:\n  \
             ubbnode: /usr/local/libexec/urf/ubbnode: entity not found"
            .to_owned())
    );
}

#[test]
fn a_station_with_a_helper_that_is_not_executable_is_refused_and_the_path_is_named() {
    assert_eq!(
        refused_for("/usr/local/libexec/urf/telnet", io::ErrorKind::PermissionDenied),
        Err("the station would start programs that cannot be run:\n  \
             telnet: /usr/local/libexec/urf/telnet: permission denied"
            .to_owned())
    );
}

#[test]
fn every_program_that_cannot_be_run_is_named() {
    let refused = runnable(&programs_of(WITH_TELNET), |_| Err(io::ErrorKind::NotFound.into()));
    assert_eq!(
        refused.unwrap_err().to_string(),
        "the station would start programs that cannot be run:\n  \
         userd: /usr/local/sbin/userd: entity not found\n  \
         messagesd: /usr/local/sbin/messagesd: entity not found\n  \
         telnet: /usr/local/libexec/urf/telnet: entity not found\n  \
         ubbnode: /usr/local/libexec/urf/ubbnode: entity not found"
    );
}

fn searched(commands: &[&str], path: &str) -> Option<String> {
    let spawns: Vec<String> = commands
        .iter()
        .enumerate()
        .map(|(n, command)| {
            format!("    spawn \"S{n}\" {{ command \"{command}\"; attach \"socket\"; }}\n")
        })
        .collect();
    let station = "station { id \"KZ2X\"; storage \"/var/lib/urf\"; sockets \"/run/urf\"; }";
    let programs = programs_of(&format!("{station}\nservices {{\n{}}}\n", spawns.concat()));
    path_searched(&programs, OsStr::new(path))
}

#[test]
fn the_path_is_given_once_when_any_program_is_only_a_name() {
    assert_eq!(
        searched(&["/usr/local/bin/wx", "tip", "pat"], "/usr/local/bin:/usr/bin"),
        Some("PATH searched: /usr/local/bin:/usr/bin".to_owned())
    );
}

#[test]
fn the_path_is_not_given_when_every_program_is_in_a_directory_the_station_names() {
    assert_eq!(searched(&["/usr/local/bin/wx", "bin/tip"], "/usr/local/bin:/usr/bin"), None);
}

#[test]
fn a_program_that_is_only_a_name_is_looked_for_in_the_path_given() {
    let dir = tempfile::tempdir().unwrap();
    let wx = dir.path().join("wx");
    std::fs::write(&wx, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&wx, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths([Path::new("/nonexistent"), dir.path()]).unwrap();
    assert!(executable(Path::new("wx"), &path).is_ok());

    let refused = executable(Path::new("wx"), OsStr::new("/nonexistent/a:/nonexistent/b"));
    assert_eq!(
        refused.unwrap_err().to_string(),
        "not found in PATH, which is /nonexistent/a:/nonexistent/b"
    );
}
