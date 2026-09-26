// SPDX-License-Identifier: MIT

use super::*;

#[test]
fn what_the_program_writes_crosses_to_the_port_and_back() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let line = SerialLine::to_port(port, Duration::from_secs(5));
    let (mut far, _) = listener.accept().unwrap();
    far.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

    let mut program = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(line.slave())
        .unwrap();
    // FEND and a newline, which a line discipline would not pass as
    // they are.
    program.write_all(b"\xc0to the port\n\xc0").unwrap();
    let mut heard = [0u8; 14];
    far.read_exact(&mut heard).unwrap();
    assert_eq!(&heard, b"\xc0to the port\n\xc0");

    far.write_all(b"\xc0\rand back\xc0").unwrap();
    let mut heard = [0u8; 11];
    program.read_exact(&mut heard).unwrap();
    assert_eq!(&heard, b"\xc0\rand back\xc0");
}
