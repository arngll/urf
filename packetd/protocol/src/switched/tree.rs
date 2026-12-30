// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use urf::arngll::Address;
use urf::port;

use crate::arngll::hello::{Hello, HelloTime, Identity};

const HELLOS_LOST_IN_A_ROW: u8 = 2;
pub const HELLO_TIMES_A_FRAME_WAITS: u8 = 1;
pub const WAIT: u8 = 2 + HELLOS_LOST_IN_A_ROW + HELLO_TIMES_A_FRAME_WAITS;
const FORGOTTEN_AFTER: u8 = HELLOS_LOST_IN_A_ROW + 1;
const CEILING: u8 = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    pub hello: Hello,
    pub sender: Address,
}

impl Heard {
    fn is_better_than(&self, other: &Self) -> bool {
        self.rank() < other.rank()
    }

    fn rank(&self) -> impl Ord + use<> {
        let Hello { root, switches_to_root, priority, port, hello_time: _ } = self.hello;
        (root, switches_to_root, Identity { priority, address: self.sender }, port)
    }

    fn is_believed(&self) -> bool {
        self.hello.switches_to_root < CEILING
    }

    fn is_from_the_same_port_as(&self, other: &Self) -> bool {
        self.sender == other.sender && self.hello.port == other.hello.port
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Blocked,
    Open,
    TakesPart,
}

#[derive(Debug)]
pub struct Tree {
    own: Identity,
    own_hello_time: HelloTime,
    ports: BTreeMap<port::Num, Port>,
}

#[derive(Debug, Default)]
struct Port {
    kept: Option<Kept>,
    open_for: HelloTimes,
    hellos_not_sent: u8,
}

#[derive(Debug)]
struct Kept {
    heard: Heard,
    silent_for: HelloTimes,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct HelloTimes(Option<u8>);

impl HelloTimes {
    fn end_one(&mut self) {
        self.0 = Some(self.0.map_or(0, |whole| whole.saturating_add(1)));
    }

    fn are_at_least(self, count: u8) -> bool {
        self.0.is_some_and(|whole| whole >= count)
    }
}

impl Port {
    fn hear(&mut self, heard: Heard) {
        let keeps = self.kept.as_ref().is_none_or(|kept| {
            heard.is_better_than(&kept.heard) || heard.is_from_the_same_port_as(&kept.heard)
        });
        if keeps {
            self.kept = Some(Kept { heard, silent_for: HelloTimes::default() });
        }
    }

    fn end_hello_time(&mut self, hello_went_out: bool) {
        if let Some(kept) = &mut self.kept {
            kept.silent_for.end_one();
        }
        self.kept.take_if(|kept| kept.silent_for.are_at_least(FORGOTTEN_AFTER));
        self.hellos_not_sent =
            if hello_went_out { 0 } else { self.hellos_not_sent.saturating_add(1) };
        self.open_for.end_one();
        if self.hellos_not_sent >= FORGOTTEN_AFTER {
            self.start_wait_over();
        }
    }

    fn start_wait_over(&mut self) {
        self.open_for = HelloTimes::default();
    }

    fn believes(&self) -> Option<&Heard> {
        self.kept.as_ref().map(|kept| &kept.heard).filter(|heard| heard.is_believed())
    }
}

impl Tree {
    pub fn new(
        own: Identity,
        own_hello_time: HelloTime,
        ports: impl IntoIterator<Item = port::Num>,
    ) -> Self {
        let ports = ports.into_iter().map(|port| (port, Port::default())).collect();
        Self { own, own_hello_time, ports }
    }

    pub fn hear(&mut self, heard: Heard, on: port::Num) {
        if let Some(port) = self.ports.get_mut(&on) {
            port.hear(heard);
            self.start_blocked_ports_over();
        }
    }

    pub fn hello_time_ended(&mut self, hello_went_out: impl Fn(port::Num) -> bool) {
        for (&num, port) in &mut self.ports {
            port.end_hello_time(hello_went_out(num));
        }
        self.start_blocked_ports_over();
    }

    pub fn own(&self) -> Identity {
        self.own
    }

    pub fn root(&self) -> Identity {
        self.toward_root().map_or(self.own, |(_, heard)| heard.hello.root)
    }

    pub fn root_port(&self) -> Option<port::Num> {
        self.toward_root().map(|(port, _)| port)
    }

    pub fn hello_time(&self) -> HelloTime {
        self.toward_root().map_or(self.own_hello_time, |(_, heard)| heard.hello.hello_time)
    }

    pub fn hello(&self, port: port::Num) -> Hello {
        let toward_root = self.toward_root().map(|(_, heard)| &heard.hello);
        Hello {
            root: toward_root.map_or(self.own, |hello| hello.root),
            switches_to_root: toward_root.map_or(0, |hello| hello.switches_to_root + 1),
            priority: self.own.priority,
            port: port.get(),
            hello_time: toward_root.map_or(self.own_hello_time, |hello| hello.hello_time),
        }
    }

    pub fn standings(&self) -> BTreeMap<port::Num, Standing> {
        self.ports.iter().map(|(&num, port)| (num, self.standing(num, port))).collect()
    }

    pub fn takes_part(&self, num: port::Num) -> bool {
        self.ports.get(&num).is_some_and(|port| self.standing(num, port) == Standing::TakesPart)
    }

    fn standing(&self, num: port::Num, port: &Port) -> Standing {
        if !self.is_open(num, port) {
            Standing::Blocked
        } else if port.open_for.are_at_least(WAIT) {
            Standing::TakesPart
        } else {
            Standing::Open
        }
    }

    fn is_open(&self, num: port::Num, port: &Port) -> bool {
        let Some(kept) = &port.kept else {
            return true;
        };
        let says = Heard { hello: self.hello(num), sender: self.own.address };
        self.root_port() == Some(num) || says.is_better_than(&kept.heard)
    }

    fn toward_root(&self) -> Option<(port::Num, &Heard)> {
        self.ports
            .iter()
            .filter_map(|(&num, port)| port.believes().map(|heard| (num, heard)))
            .filter(|(_, heard)| heard.hello.root < self.own)
            .min_by_key(|(num, heard)| (heard.rank(), *num))
    }

    fn start_blocked_ports_over(&mut self) {
        for (num, standing) in self.standings() {
            if standing == Standing::Blocked
                && let Some(port) = self.ports.get_mut(&num)
            {
                port.start_wait_over();
            }
        }
    }
}

#[cfg(test)]
mod tests;
