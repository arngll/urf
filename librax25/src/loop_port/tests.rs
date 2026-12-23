// SPDX-License-Identifier: ISC

use super::{Config, NotALine};
use crate::field::text;

const DEFAULTS: Config = Config::DEFAULT;

fn refused(line: &str) -> (usize, NotALine) {
    let refused = Config::read(line.as_bytes()).unwrap_err();
    (refused.line, refused.why)
}

#[test]
fn a_file_of_comments_and_blank_lines_leaves_the_defaults() {
    let config = Config::read(b"# the loop port\n\n  \t\n   # nothing\n").unwrap();
    assert_eq!(config, DEFAULTS);
    assert_eq!(config.loop_socket, text(b"/var/run/ax25/sockets/ax25netd.sock"));
    assert_eq!((config.loop_tcp_enabled, config.loop_tcp_port), (0, 8200));
    assert_eq!((config.group_mode, config.group_name), (2, text(b"")));
    assert_eq!(config.loop_mode, 0o1775);
}

#[test]
fn the_last_of_two_lines_about_one_thing_counts() {
    let config = Config::read(b"loop tcp 8300\nloop tcp 8400\n").unwrap();
    assert_eq!(config, Config { loop_tcp_enabled: 1, loop_tcp_port: 8400, ..DEFAULTS });
}

#[test]
fn no_disables_the_socket_and_the_tcp_port_and_yes_gives_the_usual_tcp_port() {
    let config = Config::read(b"loop socket no\nloop tcp yes\n").unwrap();
    assert_eq!(config, Config { loop_socket: text(b""), loop_tcp_enabled: 1, ..DEFAULTS });
    assert_eq!(Config::read(b"loop tcp 8300\nloop tcp no\n").unwrap(), DEFAULTS);
}

#[test]
fn a_group_is_all_or_default_or_named() {
    let named = Config { group_mode: 1, group_name: text(b"ham"), ..DEFAULTS };
    assert_eq!(Config::read(b"loop group ham\n").unwrap(), named);
    let number = Config { group_mode: 1, group_name: text(b"984"), ..DEFAULTS };
    assert_eq!(Config::read(b"loop group 984\n").unwrap(), number);
    assert_eq!(
        Config::read(b"loop group ham\nloop group default\n").unwrap(),
        Config { group_mode: 0, ..DEFAULTS }
    );
    assert_eq!(Config::read(b"loop group ham\nloop group all\n").unwrap(), DEFAULTS);
}

#[test]
fn a_line_that_is_not_one_of_the_four_is_refused_with_its_number() {
    assert_eq!(refused("loop tcp no\nport tcp no\n"), (2, NotALine::Directive));
    assert_eq!(refused("loop"), (1, NotALine::Directive));
    assert_eq!(refused("loop color red"), (1, NotALine::Directive));
    assert_eq!(refused("loop tcp"), (1, NotALine::Value));
    assert_eq!(refused("loop tcp 8300 8400"), (1, NotALine::Value));
    assert_eq!(refused("loop tcp 0"), (1, NotALine::Value));
    assert_eq!(refused("loop tcp 65536"), (1, NotALine::Value));
    assert_eq!(refused("loop mode 1779"), (1, NotALine::Value));
    assert_eq!(refused("loop mode 10000"), (1, NotALine::Value));
}

#[test]
fn a_path_and_a_group_have_room_for_their_null() {
    let path = "p".repeat(107);
    let config = Config::read(format!("loop socket {path}").as_bytes()).unwrap();
    assert_eq!(config.loop_socket, text(path.as_bytes()));
    assert_eq!(refused(&format!("loop socket {path}p")), (1, NotALine::Value));

    let group = "g".repeat(63);
    let config = Config::read(format!("loop group {group}").as_bytes()).unwrap();
    assert_eq!(config.group_name, text(group.as_bytes()));
    assert_eq!(refused(&format!("loop group {group}g")), (1, NotALine::Value));
}
