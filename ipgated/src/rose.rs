// SPDX-License-Identifier: ISC

use bytes::Bytes;
use tokio::sync::watch;
use urf::packet::{Arrival, Endpoint, Handle, Rung};
use urf::types::rose::Address;
use urf::types::station;
use urf::wire::Settings;
use urf::wire::calls::{Bind, Rose};
use urf::wire::rose::{self, Digipeaters, Identifiers, UserData};

use crate::lines::{Event, Line, Lines, Told, Unwritten};

const IPV4: u8 = 4;
const IP: u8 = 0xCC;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Heard {
    Connected(Address),
    Answered { from: Address, circuit: u64 },
    Spare(u64),
    Failed(Address),
    Carried { from: Address, circuit: u64, packet: Bytes },
    Unreadable,
    Lost(u64),
    Closed(Address),
    Bound(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    TooLong,
    Unsent,
}

pub(crate) struct Side {
    endpoint: Endpoint<Rose>,
    bound: watch::Receiver<bool>,
    lines: Lines<Address>,
}

fn callsign() -> station::Id {
    station::Id::try_from("IP").expect("IP is a callsign")
}

fn ip() -> UserData {
    UserData::new(Bytes::from_static(&[IP])).expect("one octet")
}

fn ipv4(packet: &[u8]) -> bool {
    packet.first().is_some_and(|first| first >> 4 == IPV4)
}

impl Side {
    pub(crate) async fn bind(handle: Handle, address: Address) -> Result<Self, urf::packet::Error> {
        let identifiers = Identifiers::new([IP]);
        let name = rose::Name { address, ax25: Some(callsign()), identifiers };
        let endpoint = handle.bind::<Rose>(Bind { name, backlog: None, answer_time: None }).await?;
        let bound = endpoint.bound();
        Ok(Self { endpoint, bound, lines: Lines::new() })
    }

    pub(crate) fn connect(&self, to: Address) {
        let dial = rose::Dial {
            destination: to,
            called: Some(callsign()),
            via: Digipeaters::DIRECT,
            options: Settings::default(),
            user_data: ip(),
        };
        let (dialing, told) = (self.endpoint.dial(dial), self.lines.teller());
        tokio::spawn(async move {
            let connected = match dialing.await {
                Ok(dialing) => dialing.connected().await.ok(),
                Err(_) => None,
            };
            let told_now = match connected {
                Some(circuit) => Told::Connected(to, Line::start(to, circuit, told.clone())),
                None => Told::Failed(to),
            };
            let _ = told.send(told_now);
        });
    }

    pub(crate) fn write(&self, to: Address, packet: Bytes) -> Result<(), Refused> {
        self.lines.write(to, packet).map_err(|unwritten| match unwritten {
            Unwritten::TooLong => Refused::TooLong,
            Unwritten::NoCircuit | Unwritten::Full => Refused::Unsent,
        })
    }

    pub(crate) fn adopt(&mut self, from: Address, circuit: u64) {
        self.lines.adopt(from, circuit);
    }

    pub(crate) fn disconnect(&mut self, to: Address) {
        self.lines.disconnect(to);
    }

    pub(crate) fn stop_reading(&mut self, circuit: u64) {
        self.lines.stop_reading(circuit);
    }

    pub(crate) fn lose_circuits(&mut self) {
        self.lines.lose();
    }

    fn ring(&self, mut rung: Rung<Rose>) {
        let told = self.lines.teller();
        tokio::spawn(async move {
            let from = rung.caller().remote.address;
            if let Ok(circuit) = rung.answer(Settings::default()).await {
                let _ = told.send(Told::Answered(from, Line::start(from, circuit, told.clone())));
            }
        });
    }

    pub(crate) async fn next(&mut self) -> Option<Heard> {
        loop {
            let arrival = tokio::select! {
                arrival = self.endpoint.next() => arrival?,
                changed = self.bound.changed() => {
                    changed.ok()?;
                    return Some(Heard::Bound(*self.bound.borrow()));
                }
                event = self.lines.next() => return event.map(heard),
            };
            if let Arrival::Ring(rung) = arrival {
                self.ring(rung);
            }
        }
    }
}

fn heard(event: Event<Address>) -> Heard {
    match event {
        Event::Connected(to) => Heard::Connected(to),
        Event::Answered { from, circuit } => Heard::Answered { from, circuit },
        Event::Spare(circuit) => Heard::Spare(circuit),
        Event::Failed(to) => Heard::Failed(to),
        Event::Packet { from, circuit, packet } if ipv4(&packet) => {
            Heard::Carried { from, circuit, packet }
        }
        Event::Packet { .. } | Event::Unreadable => Heard::Unreadable,
        Event::Lost(packets) => Heard::Lost(packets),
        Event::Closed(from) => Heard::Closed(from),
    }
}

#[cfg(test)]
mod tests;
