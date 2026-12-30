// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use protocol::LinkFrame;
use protocol::arngll::beacon::MacCommand;
use protocol::arngll::hello::{Hello, HelloTime, Identity};
use protocol::arngll::relay::{self, Arrived};
use protocol::arngll::{FrameInfo, FrameType};
use protocol::switched::Ports;
use protocol::switched::tree::{HELLO_TIMES_A_FRAME_WAITS, Heard, Standing, Tree, WAIT};
use tracing::info;
use urf::arngll::link::Framing;
use urf::arngll::{Address, HamAddr};
use urf::packet::link::Reception;

use super::Handle;
use crate::config::{SpanningTree, SwitchName};
use crate::port::{self, Leaving, Mac, Waits, WentOut};
use crate::security::NotHeard;

#[derive(Debug)]
pub(super) struct Switch {
    pub(super) ports: Ports<port::Num>,
    spanning: Option<Spanning>,
}

#[derive(Debug)]
pub(super) struct Spanning {
    switch: SwitchName,
    config: SpanningTree,
    ports: BTreeMap<port::Num, port::Name>,
    running: Option<Running>,
}

#[derive(Debug)]
struct Running {
    tree: Tree,
    began: Instant,
    said: BTreeMap<port::Num, WentOut>,
}

struct Saying {
    port: port::Num,
    hello: Hello,
    waits: Waits,
}

#[derive(Default)]
struct Standings {
    root: Option<Identity>,
    ports: BTreeMap<port::Num, Standing>,
}

impl Running {
    fn next_due(&self) -> Instant {
        self.began + self.tree.hello_time().duration()
    }

    fn end_hello_time(&mut self, now: Instant) {
        let Self { tree, began, said } = self;
        tree.hello_time_ended(|port| said.get(&port).is_some_and(WentOut::is_told));
        *began = now;
    }

    fn says_on(&mut self, port: port::Num) -> Saying {
        let went_out = WentOut::default();
        self.said.insert(port, went_out.clone());
        let waits = Waits::HelloUntil { until: self.next_due(), went_out };
        Saying { port, hello: self.tree.hello(port), waits }
    }
}

impl Spanning {
    pub(super) fn new(
        switch: SwitchName,
        config: SpanningTree,
        ports: BTreeMap<port::Num, port::Name>,
    ) -> Self {
        Self { switch, config, ports, running: None }
    }

    fn running_as(&self, station: Address) -> Option<&Running> {
        self.running.as_ref().filter(|running| running.tree.own() == self.identity(station))
    }

    fn identity(&self, station: Address) -> Identity {
        Identity { priority: self.config.priority, address: station }
    }

    fn hello_time(&self) -> HelloTime {
        self.running.as_ref().map_or(self.config.hello, |running| running.tree.hello_time())
    }

    fn standings(&self) -> Standings {
        self.running.as_ref().map_or_else(Standings::default, |running| Standings {
            root: Some(running.tree.root()),
            ports: running.tree.standings(),
        })
    }

    fn log_changes_since(&self, before: &Standings) {
        let now = self.standings();
        let Some(root) = now.root else {
            return;
        };
        if before.root != now.root {
            info!(switch = %self.switch, root = %root.address, priority = root.priority,
                "spanning tree has a new root");
        }
        for (num, standing) in now.ports {
            if before.ports.get(&num) == Some(&standing) {
                continue;
            }
            let (switch, port, root) = (&self.switch, &self.ports[&num], root.address);
            match standing {
                Standing::Blocked => info!(%switch, %port, %root, "port is blocked"),
                Standing::Open => {
                    info!(%switch, %port, %root, "port is open and waits to take part")
                }
                Standing::TakesPart => info!(%switch, %port, %root, "port takes part"),
            }
        }
    }
}

impl Switch {
    pub(super) fn new(mut ports: Ports<port::Num>, spanning: Option<Spanning>) -> Self {
        if spanning.is_some() {
            ports.set_taking_part(Vec::new());
        }
        Self { ports, spanning }
    }

    pub(super) fn waits_when_sent_on(&self, now: Instant) -> Waits {
        self.spanning.as_ref().map_or(Waits::AsLongAsItTakes, |spanning| {
            let most = spanning.hello_time().duration() * u32::from(HELLO_TIMES_A_FRAME_WAITS);
            Waits::SentOnUntil(now + most)
        })
    }

    fn until_hellos(&self, station: Address, now: Instant) -> Option<Duration> {
        let running = self.spanning.as_ref()?.running_as(station);
        Some(
            running.map_or(Duration::ZERO, |running| {
                running.next_due().saturating_duration_since(now)
            }),
        )
    }

    fn hellos_due(&mut self, station: Option<Address>, now: Instant) -> Vec<Saying> {
        self.changing(|spanning| {
            let Some(station) = station else {
                spanning.running = None;
                return Vec::new();
            };
            if spanning.running_as(station).is_some_and(|running| now < running.next_due()) {
                return Vec::new();
            }
            let own = spanning.identity(station);
            let ports = spanning.ports.keys().copied();
            let mut running = match spanning.running.take() {
                Some(mut running) if running.tree.own() == own => {
                    running.end_hello_time(now);
                    running
                }
                _ => Running {
                    tree: Tree::new(own, spanning.config.hello, ports.clone()),
                    began: now,
                    said: BTreeMap::new(),
                },
            };
            let saying = ports.map(|port| running.says_on(port)).collect();
            spanning.running = Some(running);
            saying
        })
        .unwrap_or_default()
    }

    fn hear(&mut self, heard: Heard, on: port::Num) {
        self.changing(|spanning| {
            if let Some(running) = &mut spanning.running {
                running.tree.hear(heard, on);
            }
        });
    }

    fn changing<R>(&mut self, change: impl FnOnce(&mut Spanning) -> R) -> Option<R> {
        let spanning = self.spanning.as_mut()?;
        let before = spanning.standings();
        let result = change(spanning);
        spanning.log_changes_since(&before);
        let taking_part = spanning
            .standings()
            .ports
            .into_iter()
            .filter(|(_, standing)| *standing == Standing::TakesPart)
            .map(|(port, _)| port);
        self.ports.set_taking_part(taking_part.collect());
        self.ports.forget_stations_after(spanning.hello_time().duration() * u32::from(WAIT));
        Some(result)
    }
}

impl Handle {
    pub(crate) fn has_spanning_tree(&self) -> bool {
        self.shared.switched.switches().any(|switch| switch.lock().spanning.is_some())
    }

    pub(crate) fn until_hellos(&self, port: port::Num, now: Instant) -> Option<Duration> {
        if !self.ports_started() {
            return None;
        }
        let station = self.arngll_station(port)?;
        self.shared.switched.of(port)?.lock().until_hellos(station, now)
    }

    pub(crate) fn say_due_hellos(&self, port: port::Num, now: Instant) {
        if !self.ports_started() {
            return;
        }
        let Some(switch) = self.shared.switched.of(port) else {
            return;
        };
        let station = self.arngll_station(port);
        let due = switch.lock().hellos_due(station, now);
        for saying in due {
            if let Some(station) = station {
                self.say_hello(station, saying);
            }
        }
    }

    fn arngll_station(&self, port: port::Num) -> Option<Address> {
        self.mac(port)?.hamaddr().and_then(Address::of)
    }

    fn say_hello(&self, station: Address, Saying { port, hello, waits }: Saying) {
        let Some(mac) = self.mac(port) else {
            return;
        };
        let info = FrameInfo::data(HamAddr::BROADCAST, station.ham_addr(), None)
            .as_type(FrameType::MacCommand);
        let payload = MacCommand::Hello(hello).encode();
        let sent = mac.arngll_from_us(&info, &payload).and_then(|hello| {
            hello.send(|frame| {
                if let Some((mac, leaving)) = self.arngll_leaving(port, frame, None, Framing::Hdlc)
                {
                    mac.transmit(Leaving { waits, ..leaving });
                }
            })
        });
        if let Err(refused) = sent {
            tracing::warn!(port = %mac.name(), %refused, "ARNGLL: hello not sent");
        }
    }

    pub(super) fn hear_command_to_all(
        &self,
        (port_id, mac): (port::Num, &Mac),
        frame: &LinkFrame,
        raw: &[u8],
        reception: Option<Reception>,
        now: Instant,
    ) -> bool {
        let LinkFrame::Arngll(info, payload) = frame else {
            return false;
        };
        let to_all = info.frame_type() == FrameType::MacCommand && info.dst() == HamAddr::BROADCAST;
        let Some(switch) = self.shared.switched.of(port_id).filter(|_| to_all) else {
            return false;
        };
        let relay::Heard::Arrived(arrived) = relay::Heard::of(info.clone(), payload, raw) else {
            return false;
        };
        if switch.lock().spanning.is_none() {
            return false;
        }
        let opened = mac.hear_arngll(&arrived, now);
        match &opened {
            Ok(opened) if Hello::is_said_by(opened) => {
                if let Some(heard) = heard_hello(&arrived, opened) {
                    switch.lock().hear(heard, port_id);
                } else {
                    tracing::debug!(port = %mac.name(), from = %info.src().to_callsign(),
                        "ARNGLL: hello that does not parse");
                }
                return true;
            }
            Err(NotHeard::Replay | NotHeard::Repeat | NotHeard::Unknown)
                if Hello::is_said_by(payload) => {}
            Ok(_) | Err(_) => {
                self.switch_onward((port_id, mac), frame, raw, now);
            }
        }
        self.take_opened((port_id, mac), &arrived, opened, reception, now);
        true
    }
}

fn heard_hello(frame: &Arrived<'_>, payload: &[u8]) -> Option<Heard> {
    let Ok(MacCommand::Hello(hello)) = MacCommand::parse(payload) else {
        return None;
    };
    Some(Heard { hello, sender: Address::of(frame.info().src())? })
}

#[cfg(test)]
mod tests;
