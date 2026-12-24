// SPDX-License-Identifier: ISC

use bytes::Bytes;
use rax25_testkit::program::Linking;

use crate::lsockemud::programs::SOURCES;
use crate::lsockemud::programs::calls::{Station, established, until};

#[test]
fn an_error_after_the_first_message_of_recvmmsg_is_so_error_once_or_the_next_recvmmsgs() {
    let station = Station::start(Some(established()));
    let program = SOURCES.build("pending_error.c", Linking::Linked);
    let running = program.start(station.lsockemud.path(), &[]);
    until(|| station.recorder.connects().len() == 1);
    for message in [&b"one\r"[..], b"two\r"] {
        station.recorder.send_on(0, Bytes::from_static(message));
    }
    let expected = "socket: descriptor EDOM\n\
                    bind: 0 EDOM\n\
                    connect: 0 EDOM\n\
                    recvmmsg: 1 EDOM\n\
                    getsockopt(SOL_SOCKET, SO_ERROR): 0 EDOM\n\
                    \x20 error: EINVAL\n\
                    getsockopt(SOL_SOCKET, SO_ERROR): 0 EDOM\n\
                    \x20 error: 0\n\
                    recvmmsg: 1 EDOM\n\
                    recvmmsg: -1 EINVAL\n\
                    recvmmsg: -1 EAGAIN\n\
                    close: 0 EDOM\n";
    assert_eq!(running.output(), expected);
}
