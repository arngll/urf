// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;
use std::time::Instant;

use bytes::Bytes;
use urf::packet::Handle;
use urf::types::station;

use super::{Carry, Services, Why, addresses};
use crate::ax25::{Dropped, Heard, Side};
use crate::circuits::{self, Circuits, Crossing};
use crate::config::{self, Mode};
use crate::fib;
use crate::resolve::{self, Resolve};

pub(super) struct Ax25 {
    config: config::Ax25,
    resolve: Resolve<Ipv4Addr, station::Id>,
    circuits: Circuits<station::Id>,
    side: Side,
}

fn why(dropped: Dropped) -> Why {
    match dropped {
        Dropped::NotIpv4 => Why::NotIpv4,
        Dropped::Unsent => Why::Unsent,
        Dropped::TooLong => Why::TooLong,
    }
}

fn sent(shell: &mut impl Services, sent: Result<(), Dropped>) {
    if let Err(dropped) = sent {
        shell.count(why(dropped));
    }
}

impl Ax25 {
    pub(super) async fn bind(
        handle: Handle,
        config: config::Ax25,
    ) -> Result<Self, urf::packet::Error> {
        let side = Side::bind(handle, config.port.clone(), config.clone()).await?;
        let resolve = Resolve::new(config.arp.clone());
        Ok(Self { config, resolve, circuits: Circuits::new(Crossing::Answered), side })
    }

    async fn mtu(&self, shell: &mut impl Services) {
        if let Some(port) = self.side.port().await {
            shell.mtu(usize::try_from(port.largest_frame).unwrap_or(usize::MAX));
        } else {
            tracing::warn!("packetd does not describe port {}", self.config.port);
        }
    }

    async fn rebound(&mut self, shell: &mut impl Services, bound: bool) {
        if bound {
            self.mtu(shell).await;
        } else {
            self.resolve.forget_waiting();
            self.circuits.lost();
            self.side.lose_circuits();
        }
        shell.carrier(bound);
    }

    async fn connected(&mut self, shell: &mut impl Services, heard: Heard) -> Option<Heard> {
        let now = shell.now();
        let steered = match heard {
            Heard::Connected(to) => self.circuits.connected(now, to),
            Heard::Answered { from, circuit } => match self.circuits.answered(now, from) {
                Some(released) => {
                    self.side.adopt(from, circuit);
                    released
                }
                None => Vec::new(),
            },
            Heard::Failed(to) => self.circuits.failed(now, to),
            Heard::Closed(to) => self.circuits.closed(to),
            Heard::Carried { from, packet } => {
                self.circuits.carried(now, from);
                shell.write(&packet).await;
                Vec::new()
            }
            heard => return Some(heard),
        };
        self.steer(shell, steered).await;
        None
    }

    async fn unconnected(&mut self, shell: &mut impl Services, heard: Heard) {
        match heard {
            Heard::Packet(packet) => shell.write(&packet).await,
            Heard::Arp(arp) => {
                let ours = shell.addresses().await.unwrap_or_default();
                let actions = self.resolve.heard(shell.now(), &addresses(&ours), arp.into());
                self.act(shell, actions).await;
            }
            Heard::Unreadable => shell.count(Why::Unreadable),
            Heard::PortChanged(port) => {
                shell.mtu(usize::try_from(port.largest_frame).unwrap_or(usize::MAX));
            }
            Heard::Lost(_) => shell.count(Why::Lost),
            Heard::Bound(_)
            | Heard::Connected(_)
            | Heard::Answered { .. }
            | Heard::Failed(_)
            | Heard::Closed(_)
            | Heard::Carried { .. } => {}
        }
    }

    async fn act(
        &mut self,
        shell: &mut impl Services,
        actions: Vec<resolve::Action<Ipv4Addr, station::Id>>,
    ) {
        let local = self.config.id;
        for action in actions {
            let done = match action {
                resolve::Action::Ask { target, from } => {
                    self.side.ask(resolve::request(local, from, target)).await
                }
                resolve::Action::Answer { target, asker: Some(asker) } => {
                    self.side.answer(asker.1, resolve::reply_to(local, target, asker)).await
                }
                resolve::Action::Answer { asker: None, .. } => Ok(()),
                resolve::Action::Send { to, via, packet }
                    if self.config.mode_to(to) == Mode::Vc =>
                {
                    self.on_circuit(shell, to, via, packet).await;
                    Ok(())
                }
                resolve::Action::Send { to, packet, .. } => self.side.send(to, packet).await,
                resolve::Action::Write(unreachable) => {
                    shell.unreachable(&unreachable).await;
                    Ok(())
                }
            };
            sent(shell, done);
        }
    }

    async fn on_circuit(
        &mut self,
        shell: &mut impl Services,
        to: station::Id,
        via: Ipv4Addr,
        packet: Bytes,
    ) {
        let steered = self.circuits.packet(shell.now(), to, via, packet);
        self.steer(shell, steered).await;
    }

    async fn steer(
        &mut self,
        shell: &mut impl Services,
        actions: Vec<circuits::Action<station::Id>>,
    ) {
        for action in actions {
            match action {
                circuits::Action::Connect(to) => self.side.connect(to),
                circuits::Action::Send { to, packet } => sent(shell, self.side.write(to, packet)),
                circuits::Action::Disconnect(to) => self.side.disconnect(to),
                circuits::Action::Write(unreachable) => shell.unreachable(&unreachable).await,
            }
        }
    }
}

impl Carry for Ax25 {
    type Heard = Heard;
    type Version = Ipv4Addr;

    async fn next(&mut self) -> Option<Heard> {
        self.side.next().await
    }

    fn deadline(&self) -> Option<Instant> {
        [self.resolve.deadline(), self.circuits.deadline()].into_iter().flatten().min()
    }

    async fn attached(&mut self, shell: &mut impl Services) -> bool {
        self.mtu(shell).await;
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
            let done = self.side.broadcast(packet).await;
            return sent(shell, done);
        }
        let Some(next_hop) = shell.next_hop(destination).await else {
            return shell.count(Why::Unrouted);
        };
        let actions = self.resolve.packet(shell.now(), &addresses(&ours), next_hop, packet);
        self.act(shell, actions).await;
    }

    async fn heard(&mut self, shell: &mut impl Services, heard: Heard, bound: bool) -> bool {
        match heard {
            Heard::Bound(now) if now != bound => {
                self.rebound(shell, now).await;
                now
            }
            heard => {
                if let Some(heard) = self.connected(shell, heard).await {
                    self.unconnected(shell, heard).await;
                }
                bound
            }
        }
    }

    async fn tick(&mut self, shell: &mut impl Services) {
        let now = shell.now();
        let ours = shell.addresses().await.unwrap_or_default();
        let actions = self.resolve.tick(now, &addresses(&ours));
        self.act(shell, actions).await;
        let idle = self.circuits.tick(now);
        self.steer(shell, idle).await;
    }
}
