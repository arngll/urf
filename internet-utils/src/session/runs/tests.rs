// SPDX-License-Identifier: ISC

use std::time::Duration;

use super::*;
use urf::config::services::{Attach, Destination, Name};
use urf::session::Destinations;
use urf::transport::Address;
use urf_term::{Charset, Config, EchoPolicy, LineEnding};

const EVERY_SERVICE: &str = r#"
station { id "N7LEM" }
services {
    bbs {
        address ax25 "N7LEM-1"
        address tcp "127.0.0.1" 8015
        abtp { address ax25 "N7LEM-5" }
    }
    chat {
        address ax25 "N7LEM-4"
        address tcp "127.0.0.1" 8010
    }
    convers {
        address ax25 "N7LEM-6"
        address tcp "127.0.0.1" 8016
    }
    gateway "DX" {
        call netrom "DOTNOD"
        address ax25 "N7LEM-7"
        address tcp "127.0.0.1" 8017
    }
    spawn "WX" {
        command "/usr/local/bin/wx" "--raw"
        address ax25 "N7LEM-8"
        address tcp "127.0.0.1" 8011
        attach "pty"
    }
    spawn "TIP" {
        command "/usr/local/bin/tip"
        address ax25 "N7LEM-11"
        attach "pty" signals=#false
    }
    spawn "FBB" {
        command "/usr/local/bin/xfbbd" "-s"
        address ax25 "N7LEM-12"
        address tcp "127.0.0.1" 8012
        attach "socket"
    }
    spawn "DXC" {
        command "/usr/local/bin/dxc" "--radio"
        address ax25 "N7LEM-13"
        attach "tty"
    }
    spawn "telnet" {
        command "/usr/local/bin/menu"
        address tcp "127.0.0.1" 8013
        attach "pty"
    }
    spawn "ssh" {
        command "/usr/local/bin/keys"
        address tcp "127.0.0.1" 8014
        attach "socket"
    }
}
ttylink {
    address ax25 "N7LEM-10"
    address tcp "127.0.0.1" 87
    operator { address tcp "127.0.0.1" 9030; callsign "N7LEM"; slots 1; }
}
"#;

fn destinations() -> Destinations {
    let config = urf::config::parse_kdl_station_config(EVERY_SERVICE).unwrap().into_config();
    Destinations::from_config(&config).unwrap()
}

fn described(service: &Service) -> String {
    match Runs::of(service, Path::new("/usr/lib/urf/ubbnode")) {
        Runs::Program { program, mode } => {
            let Program { path, args, attach, service } = program;
            let args: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap()).collect();
            format!("{} {} as {service}, {attach:?}, {mode:?}", path.display(), args.join(" "))
        }
        Runs::TtyLink(()) => "ttylink".to_owned(),
    }
}

#[test]
fn each_kind_of_service_runs_ubbnode_in_its_mode_or_its_own_program_or_ttylink() {
    let destinations = destinations();
    for (called, expected) in [
        ("N7LEM", "/usr/lib/urf/ubbnode node as node, Tty, Cooked"),
        ("N7LEM-1", "/usr/lib/urf/ubbnode bbs as bbs, Tty, Cooked"),
        ("N7LEM-5", "/usr/lib/urf/ubbnode abtp as abtp, Tty, Raw"),
        ("N7LEM-4", "/usr/lib/urf/ubbnode chat as chat, Tty, Cooked"),
        ("N7LEM-6", "/usr/lib/urf/ubbnode convers as convers, Tty, Cooked"),
        ("N7LEM-7", "/usr/lib/urf/ubbnode gateway DX as gateway, Tty, Cooked"),
        ("N7LEM-8", "/usr/local/bin/wx --raw as WX, Pty { signals: true }, Cooked"),
        ("N7LEM-11", "/usr/local/bin/tip  as TIP, Pty { signals: false }, Cooked"),
        ("N7LEM-12", "/usr/local/bin/xfbbd -s as FBB, Socket, Cooked"),
        ("N7LEM-13", "/usr/local/bin/dxc --radio as DXC, Tty, Cooked"),
        ("N7LEM-10", "ttylink"),
    ] {
        let called = Address::Station(urf::types::station::Id::parse(called).unwrap());
        assert_eq!(described(&destinations.service_for(&called, None)), expected, "{called}");
    }
}

#[test]
fn a_caller_from_the_internet_reaches_what_the_service_its_listener_names_runs() {
    let destinations = destinations();
    let at = Address::Socket("127.0.0.1:8010".parse().unwrap());
    for (service, expected) in [
        ("the BBS", "/usr/lib/urf/ubbnode bbs as bbs, Tty, Cooked"),
        ("chat", "/usr/lib/urf/ubbnode chat as chat, Tty, Cooked"),
        ("the conference", "/usr/lib/urf/ubbnode convers as convers, Tty, Cooked"),
        ("DX", "/usr/lib/urf/ubbnode gateway DX as gateway, Tty, Cooked"),
        ("telnet", "/usr/local/bin/menu  as telnet, Pty { signals: true }, Cooked"),
        ("ssh", "/usr/local/bin/keys  as ssh, Socket, Cooked"),
        ("WX", "/usr/local/bin/wx --raw as WX, Pty { signals: true }, Cooked"),
        ("FBB", "/usr/local/bin/xfbbd -s as FBB, Socket, Cooked"),
        ("ttylink", "ttylink"),
    ] {
        let named = Destination::Service(Name::given(service));
        assert_eq!(described(&destinations.service_for(&at, Some(&named))), expected, "{service}");
    }
    assert_eq!(
        described(&destinations.service_for(&at, Some(&Destination::Node))),
        "/usr/lib/urf/ubbnode node as node, Tty, Cooked"
    );
}

#[test]
fn a_caller_from_the_internet_is_echoed_each_character_unless_their_own_end_echoes() {
    let settings = |local_echo| {
        let Terminal { config, hold, size } = internet_terminal(local_echo);
        assert_eq!((hold, size), (Duration::ZERO, None));
        config
    };
    let echoed = Config {
        echo: Some(EchoPolicy::Character),
        line_ending: LineEnding::CrLf,
        mode: Mode::Cooked,
        charset: Charset::Ascii,
    };
    assert_eq!(settings(false), echoed);
    assert_eq!(settings(true), Config { echo: None, ..echoed });
}

#[test]
fn a_program_on_a_pseudo_terminal_is_the_one_whose_window_matters() {
    let runs = |attach| Runs::<()>::Program {
        program: Program {
            path: "/usr/local/bin/wx".into(),
            args: Vec::new(),
            attach,
            service: "WX".to_owned(),
        },
        mode: Mode::Cooked,
    };
    assert!(runs(Attach::Pty { signals: true }).has_window());
    assert!(!runs(Attach::Tty).has_window());
    assert!(!runs(Attach::Socket).has_window());
    assert!(!Runs::TtyLink(()).has_window());
}
