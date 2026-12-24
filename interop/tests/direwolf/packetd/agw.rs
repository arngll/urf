// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

const ADDRESS: usize = 10;
const HEADER: usize = 36;
const NO_LAYER_3: u8 = 0xf0;

pub struct Agw {
    stream: TcpStream,
    channel: u8,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Message {
    pub kind: char,
    pub from: String,
    pub to: String,
    pub data: Vec<u8>,
}

impl Agw {
    pub fn registered(at: SocketAddr, channel: u8, call: &str, patience: Duration) -> Self {
        let stream = testkit::until(
            Duration::from_secs(20),
            |e| format!("Direwolf's AGW port at {at} takes no connection: {e}"),
            || TcpStream::connect(at),
        );
        stream.set_read_timeout(Some(patience)).unwrap();
        let mut agw = Self { stream, channel };
        agw.send('X', call, "", b"");
        let registered = Message { kind: 'X', from: call.into(), to: String::new(), data: vec![1] };
        assert_eq!(agw.next(), registered);
        agw
    }

    pub fn call(&mut self, local: &str, remote: &str) {
        self.send('C', local, remote, b"");
    }

    pub fn say(&mut self, local: &str, remote: &str, data: &[u8]) {
        self.send('D', local, remote, data);
    }

    pub fn send_ui(&mut self, local: &str, remote: &str, data: &[u8]) {
        self.send('M', local, remote, data);
    }

    pub fn hang_up(&mut self, local: &str, remote: &str) {
        self.send('d', local, remote, b"");
    }

    fn send(&mut self, kind: char, from: &str, to: &str, data: &[u8]) {
        let mut message = vec![0; HEADER];
        message[0] = self.channel;
        message[4] = u8::try_from(kind).unwrap();
        message[6] = NO_LAYER_3;
        message[8..8 + from.len()].copy_from_slice(from.as_bytes());
        message[18..18 + to.len()].copy_from_slice(to.as_bytes());
        let length = u32::try_from(data.len()).unwrap();
        message[28..32].copy_from_slice(&length.to_le_bytes());
        message.extend_from_slice(data);
        self.stream.write_all(&message).expect("Direwolf takes an AGW message");
    }

    pub fn next(&mut self) -> Message {
        let mut header = [0; HEADER];
        self.stream.read_exact(&mut header).expect("Direwolf sends an AGW message");
        let length = u32::from_le_bytes(header[28..32].try_into().unwrap());
        let mut data = vec![0; usize::try_from(length).unwrap()];
        self.stream.read_exact(&mut data).expect("Direwolf sends the message's data");
        Message {
            kind: char::from(header[4]),
            from: address(&header[8..8 + ADDRESS]),
            to: address(&header[18..18 + ADDRESS]),
            data,
        }
    }

    pub fn hear(&mut self, length: usize) -> Vec<u8> {
        let mut heard = Vec::new();
        while heard.len() < length {
            let message = self.next();
            assert_eq!(message.kind, 'D', "{message:?} after {} octets", heard.len());
            heard.extend(message.data);
        }
        heard
    }

    pub fn notice(&mut self) -> (char, String) {
        let Message { kind, data, .. } = self.next();
        (kind, String::from_utf8_lossy(&data).trim_end_matches(['\r', '\0']).to_owned())
    }
}

fn address(field: &[u8]) -> String {
    let text: Vec<u8> = field.iter().copied().take_while(|&octet| octet != 0).collect();
    String::from_utf8(text).expect("a callsign in ASCII")
}
