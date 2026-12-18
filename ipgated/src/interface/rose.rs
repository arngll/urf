// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;
use std::time::Instant;

use bytes::Bytes;
use urf::packet::Handle;
use urf::types::rose::Address;

use super::{Carry, Services, Why, addresses};
use crate::circuits::{self, Circuits, Crossing};
use crate::config;
use crate::fib;
use crate::hosts::{self, Hosts};
use crate::rose::{Heard, Refused, Side};

const MTU: usize = 1500;

pub(super) struct Rose {
    hosts: Hosts<Address>,
    circuits: Circuits<Address>,
    side: Side,
}

impl Rose {
    pub(super) async fn bind(
        handle: Handle,
        config: config::Rose,
    ) -> Result<Self, urf::packet::Error> {
        let side = Side::bind(handle, config.address).await?;
        let (hosts, circuits) = (Hosts::new(config.hosts), Circuits::new(Crossing::Placed));
        Ok(Self { hosts, circuits, side })
    }

    async fn act(&mut self, shell: &mut impl Services, actions: Vec<hosts::Action<Address>>) {
        for action in actions {
            match action {
                hosts::Action::Send { to, packet } => {
                    let ours = shell.addresses().await.unwrap_or_default();
                    let steered = self.circuits.packet(shell.now(), &addresses(&ours), to, packet);
                    self.steer(shell, steered).await;
                }
                hosts::Action::Write(unreachable) => shell.unreachable(&unreachable).await,
            }
        }
    }

    async fn steer(&mut self, shell: &mut impl Services, actions: Vec<circuits::Action<Address>>) {
        for action in actions {
            match action {
                circuits::Action::Connect(to) => self.side.connect(to),
                circuits::Action::Send { to, packet } => match self.side.write(to, packet) {
                    Ok(()) => {}
                    Err(Refused::TooLong) => shell.count(Why::TooLong),
                    Err(Refused::Unsent) => shell.count(Why::Unsent),
                },
                circuits::Action::Disconnect(to) => self.side.disconnect(to),
                circuits::Action::Write(unreachable) => shell.unreachable(&unreachable).await,
            }
        }
    }

    fn answered(
        &mut self,
        now: Instant,
        from: Address,
        circuit: u64,
    ) -> Vec<circuits::Action<Address>> {
        if !self.hosts.serves(&from) {
            return Vec::new();
        }
        let Some(released) = self.circuits.answered(now, from) else { return Vec::new() };
        self.side.adopt(from, circuit);
        released
    }

    fn rebound(&mut self, shell: &mut impl Services, bound: bool) {
        if !bound {
            self.circuits.lost();
            self.side.lose_circuits();
        }
        shell.carrier(bound);
    }
}

impl Carry for Rose {
    type Heard = Heard;

    async fn next(&mut self) -> Option<Heard> {
        self.side.next().await
    }

    fn deadline(&self) -> Option<Instant> {
        [self.hosts.deadline(), self.circuits.deadline()].into_iter().flatten().min()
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
        if fib::broadcast(destination, &ours) {
            return shell.count(Why::NoBroadcast);
        }
        let Some(next_hop) = shell.next_hop(destination).await else {
            return shell.count(Why::Unrouted);
        };
        let actions = self.hosts.packet(shell.now(), &addresses(&ours), next_hop, packet);
        self.act(shell, actions).await;
    }

    async fn heard(&mut self, shell: &mut impl Services, heard: Heard, bound: bool) -> bool {
        let now = shell.now();
        let steered = match heard {
            Heard::Bound(now_bound) if now_bound != bound => {
                self.rebound(shell, now_bound);
                return now_bound;
            }
            Heard::Bound(_) => return bound,
            Heard::Connected(to) => self.circuits.connected(now, to),
            Heard::Answered { from, circuit } => self.answered(now, from, circuit),
            Heard::Failed(to) => {
                let ours = shell.addresses().await.unwrap_or_default();
                self.circuits.failed(now, &addresses(&ours), to)
            }
            Heard::Closed(to) => self.circuits.closed(to),
            Heard::Carried { from, packet } => {
                self.circuits.carried(now, from);
                shell.write(&packet).await;
                Vec::new()
            }
            Heard::Unreadable => {
                shell.count(Why::Unreadable);
                Vec::new()
            }
            Heard::Lost(_) => {
                shell.count(Why::Lost);
                Vec::new()
            }
        };
        self.steer(shell, steered).await;
        bound
    }

    async fn tick(&mut self, shell: &mut impl Services) {
        let now = shell.now();
        self.hosts.tick(now);
        let idle = self.circuits.tick(now);
        self.steer(shell, idle).await;
    }
}
