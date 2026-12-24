// SPDX-License-Identifier: ISC

use bytes::Bytes;
use rax25_testkit::program::Linking;

use crate::lsockemud::programs::SOURCES;
use crate::lsockemud::programs::calls::{Station, established, until};

#[test]
fn a_program_asks_its_circuit_what_waits_and_how_much_room_and_another_socket_kills_it() {
    let station = Station::start(Some(established()));
    let program =
        SOURCES.build("circuit_ioctl.c", Linking::Linked).start(station.lsockemud.path(), &[]);
    until(|| station.recorder.connects().len() == 1);
    station.recorder.send_on(0, Bytes::from_static(b"welcome\r"));
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    poll: 1 EDOM\n\
                    ioctl(TIOCINQ): 0 EDOM\n\
                    \x20 waiting: 8\n\
                    ioctl(TIOCOUTQ): 0 EDOM\n\
                    \x20 room is SO_SNDBUF: 1\n\
                    ioctl(SIOCGSTAMP): -1 ENOTTY\n\
                    socket: descriptor EDOM\n\
                    ioctl(SIOCAX25CTLCON, AX25_KILL): 0 EDOM\n\
                    read: 8 EDOM\n\
                    read: -1 ENOTCONN\n";
    assert_eq!(program.output(), expected);
    until(|| station.recorder.disconnects(0) == 1);
}
