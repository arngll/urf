// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;
use std::time::Instant;

use bytes::Bytes;
use urf::packet::Handle;
use urf::rose::Address;

use super::hosts::Hosts;
use super::{Carry, Instead, Services, Why};
use crate::circuits::{self, Circuits, Crossing};
use crate::config;
use crate::fib;
use crate::hosts;
use crate::rose::{Heard, Refused, Side};

const MTU: usize = 1500;

pub(super) struct Rose {
    hosts: Hosts<Address>,
    circuits: Circuits<Address>,
    side: Side,
}

fn why(refused: Refused) -> Why {
    match refused {
        Refused::TooLong { .. } => Why::TooLong,
        Refused::Unsent => Why::Unsent,
    }
}

impl Rose {
    pub(super) async fn bind(
        handle: Handle,
        config: config::Rose,
        tap: bool,
    ) -> Result<Self, urf::packet::Error> {
        let side = Side::bind(handle, config.address).await?;
        let hosts = Hosts::new(config.address, config.hosts, tap);
        Ok(Self { hosts, circuits: Circuits::new(Crossing::Placed), side })
    }

    async fn act(&mut self, shell: &mut impl Services, actions: Vec<hosts::Action<Address>>) {
        for action in actions {
            match action {
                hosts::Action::Send { to, via, packet } => {
                    let steered = self.circuits.packet(shell.now(), to, via, packet);
                    self.steer(shell, steered).await;
                }
                hosts::Action::Unreachable(error) => shell.unreachable(error.as_deref()).await,
            }
        }
    }

    async fn steer(&mut self, shell: &mut impl Services, actions: Vec<circuits::Action<Address>>) {
        for action in actions {
            match action {
                circuits::Action::Connect(to) => self.side.connect(to),
                circuits::Action::Send { to, via, packet } => {
                    self.write(shell, to, via, packet).await;
                }
                circuits::Action::Disconnect(to) => self.side.disconnect(to),
                circuits::Action::StopReading(circuit) => self.side.stop_reading(circuit),
                circuits::Action::Unreachable(error) => shell.unreachable(error.as_deref()).await,
                circuits::Action::Drop => shell.count(Why::Unsent),
            }
        }
    }

    async fn write(
        &mut self,
        shell: &mut impl Services,
        to: Address,
        via: Ipv4Addr,
        packet: Bytes,
    ) {
        let Err(refused) = self.side.write(to, packet.clone()) else { return };
        let Refused::TooLong { largest } = refused else { return shell.count(why(refused)) };
        match shell.too_long(Some(via), &packet, largest) {
            Some(Instead::Answer(answer)) => self.hosts.carried(shell, to, &answer).await,
            Some(Instead::Fragments(fragments)) => {
                for fragment in fragments {
                    if let Err(refused) = self.side.write(to, fragment) {
                        return shell.count(why(refused));
                    }
                }
            }
            None => {}
        }
    }

    fn answered(
        &mut self,
        now: Instant,
        from: Address,
        circuit: u64,
    ) -> Vec<circuits::Action<Address>> {
        let served = self.hosts.table.serves(&from);
        let Some(released) = served.then(|| self.circuits.answered(now, from)).flatten() else {
            self.circuits.read(now, circuit);
            return Vec::new();
        };
        self.side.adopt(from, circuit);
        released
    }

    async fn rebound(&mut self, shell: &mut impl Services, bound: bool) {
        if !bound {
            let held = self.circuits.lost();
            self.steer(shell, held).await;
            self.side.lose_circuits();
        }
        shell.carrier(bound);
    }
}

impl Carry for Rose {
    type Heard = Heard;
    type Version = Ipv4Addr;

    async fn next(&mut self) -> Option<Heard> {
        self.side.next().await
    }

    fn deadline(&self) -> Option<Instant> {
        [self.hosts.table.deadline(), self.circuits.deadline()].into_iter().flatten().min()
    }

    async fn attached(&mut self, shell: &mut impl Services) -> bool {
        shell.mtu(MTU);
        true
    }

    async fn outbound(
        &mut self,
        shell: &mut impl Services,
        destination: Ipv4Addr,
        ours: Vec<fib::Address>,
        packet: Bytes,
    ) {
        let actions = self.hosts.outbound(shell, destination, &ours, packet).await;
        self.act(shell, actions).await;
    }

    async fn heard(&mut self, shell: &mut impl Services, heard: Heard, bound: bool) -> bool {
        let now = shell.now();
        let steered = match heard {
            Heard::Bound(now_bound) if now_bound != bound => {
                self.rebound(shell, now_bound).await;
                return now_bound;
            }
            Heard::Bound(_) => return bound,
            Heard::Connected(to) => self.circuits.connected(now, to),
            Heard::Answered { from, circuit } => self.answered(now, from, circuit),
            Heard::Spare(circuit) => {
                self.circuits.read(now, circuit);
                Vec::new()
            }
            Heard::Failed(to) => self.circuits.failed(now, to),
            Heard::Closed(to) => self.circuits.closed(to),
            Heard::Carried { from, circuit, packet } => {
                self.circuits.carried(now, from, circuit);
                self.hosts.carried(shell, from, &packet).await;
                Vec::new()
            }
            Heard::Unreadable => {
                shell.count(Why::Unreadable);
                Vec::new()
            }
            Heard::Lost(packets) => {
                shell.count_packets(Why::Lost, packets);
                Vec::new()
            }
        };
        self.steer(shell, steered).await;
        bound
    }

    async fn framed(&mut self, shell: &mut impl Services, bytes: Bytes) {
        let actions = self.hosts.framed(shell, &bytes).await;
        self.act(shell, actions).await;
    }

    async fn tick(&mut self, shell: &mut impl Services) {
        let now = shell.now();
        self.hosts.table.tick(now);
        let idle = self.circuits.tick(now);
        self.steer(shell, idle).await;
    }
}
