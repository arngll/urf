// SPDX-License-Identifier: ISC

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

const FEND: u8 = 0xc0;
const CONTROL: usize = 15;

#[derive(Clone, Copy)]
pub enum Lost {
    FromPacketd { ns: &'static [u8] },
    FromDirewolf { ns: &'static [u8] },
}

pub fn between(kiss: u16, lost: Lost) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (from_packetd, from_direwolf) = match lost {
        Lost::FromPacketd { ns } => (ns.to_vec(), Vec::new()),
        Lost::FromDirewolf { ns } => (Vec::new(), ns.to_vec()),
    };
    std::thread::spawn(move || {
        let (direwolf, _) = listener.accept().expect("Direwolf attaches");
        let ipmodemd = TcpStream::connect(("127.0.0.1", kiss)).expect("ipmodemd takes a KISS host");
        let (reader, writer) = (ipmodemd.try_clone().unwrap(), direwolf.try_clone().unwrap());
        std::thread::spawn(move || carry(reader, writer, from_packetd));
        carry(direwolf, ipmodemd, from_direwolf);
    });
    port
}

fn carry(mut from: TcpStream, mut to: TcpStream, mut lose: Vec<u8>) {
    let mut octets = [0; 4096];
    let mut frame = Vec::new();
    while let Ok(length @ 1..) = from.read(&mut octets) {
        for &octet in &octets[..length] {
            if octet != FEND {
                frame.push(octet);
                continue;
            }
            let whole = std::mem::take(&mut frame);
            let lost = lose.iter().position(|ns| whole.get(CONTROL) == Some(&(ns << 1)));
            if let Some(lost) = lost {
                lose.remove(lost);
            } else if !whole.is_empty()
                && to.write_all(&[&[FEND], &whole[..], &[FEND]].concat()).is_err()
            {
                return;
            }
        }
    }
}
