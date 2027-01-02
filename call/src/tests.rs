// SPDX-License-Identifier: ISC

use tempfile::TempDir;

use super::*;

const PACKETCTL: &str = r#"operator "KZ2X-7"
packetd {
    control unix "/run/packetd-control/control.sock"
    server unix "/run/packetd/client.sock"
}
"#;

struct Written {
    _dir: TempDir,
    config: PathBuf,
}

fn written(text: &str) -> Written {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("packetctl.kdl");
    std::fs::write(&config, text).unwrap();
    Written { _dir: dir, config }
}

fn settings(config: &Path, words: &[&str]) -> Result<Settings, String> {
    let config = config.to_str().unwrap();
    let words = ["call", "--config", config].into_iter().chain(words.iter().copied());
    Args::try_parse_from(words).unwrap().settings()
}

fn named(config: &Path, words: &[&str]) -> (String, String) {
    let Settings { server, from, .. } = settings(config, words).unwrap();
    (server.to_string(), from.to_string())
}

#[test]
fn the_address_and_the_socket_come_from_the_file_unless_they_are_given() {
    let Written { _dir, config } = written(PACKETCTL);
    let of_the_file = ("unix:/run/packetd/client.sock".to_owned(), "KZ2X-7".to_owned());
    assert_eq!(named(&config, &["vhf", "N7LEM"]), of_the_file);
    let given = ["--from", "kz2x-9", "--server", "unix:/tmp/client.sock", "vhf", "N7LEM"];
    let of_the_line = ("unix:/tmp/client.sock".to_owned(), "KZ2X-9".to_owned());
    assert_eq!(named(&config, &given), of_the_line);
}

#[test]
fn the_file_is_not_read_when_both_are_given() {
    let Written { _dir, config } = written("not {");
    let given = ["--from", "KZ2X-9", "--server", "unix:/tmp/client.sock", "N7LEM"];
    let of_the_line = ("unix:/tmp/client.sock".to_owned(), "KZ2X-9".to_owned());
    assert_eq!(named(&config, &given), of_the_line);
}

#[test]
fn what_neither_the_line_nor_the_file_gives_is_asked_for() {
    let missing = Path::new("/nonexistent/packetctl.kdl");
    assert_eq!(
        settings(missing, &["N7LEM"]).unwrap_err(),
        "no address to call from: give --from, or an operator line in /nonexistent/packetctl.kdl"
    );
    assert_eq!(
        settings(missing, &["--from", "KZ2X", "N7LEM"]).unwrap_err(),
        "packetd's client socket is not known: give --server, or a server line in the packetd \
         stanza in /nonexistent/packetctl.kdl"
    );
}

#[test]
fn a_call_needs_a_destination_and_an_idle_time_above_zero() {
    assert!(Args::try_parse_from(["call"]).is_err());
    assert!(Args::try_parse_from(["call", "--idle", "0", "N7LEM"]).is_err());
}

#[test]
fn an_idle_time_is_refused_for_a_call_with_a_screen() {
    let args = Args::try_parse_from(["call", "--idle", "30", "N7LEM"]).unwrap();
    let refused = args.without_a_screen(true).unwrap_err();
    assert_eq!(refused.status, 2);
    assert_eq!(refused.why, "--idle is for a call without a screen: give --plain too");
    assert!(args.without_a_screen(false).unwrap());
}
