// SPDX-License-Identifier: ISC

use std::num::NonZeroU8;

use protocol::ax25::Version;
use protocol::ax25::state::NegotiatedParams;
use urf_protocol::ax25::ControlField;

use super::*;
use crate::sim_tests::Stepped;
use crate::switch::Management;

pub(super) type Hops<'a> = &'a [(&'a str, bool)];

pub(super) fn along(mut frame: Frame, hops: Hops) -> Frame {
    frame.along(&hops.iter().map(|&(call, repeated)| (id(call), repeated)).collect::<Vec<_>>());
    frame
}

pub(super) fn read(sent: &[Bytes]) -> Vec<Frame> {
    sent.iter().map(|octets| Frame::parse(octets).expect("a frame")).collect()
}

pub(super) fn told(sent: &[Frame]) -> Vec<(Pid, Bytes)> {
    sent.iter()
        .filter(|frame| matches!(frame.control(), ControlField::I { .. }))
        .map(|frame| (frame.pid().expect("the PID of data"), frame.info().clone()))
        .collect()
}

pub(super) struct Station {
    pub(super) flexnet: Flexnet,
    pub(super) handle: Handle,
    pub(super) switch: switch::Handle,
    pub(super) netrom: crossbeam_channel::Receiver<FromLink>,
    management: Management,
    asked: crossbeam_channel::Receiver<Asked>,
    links: Stepped,
    wires: BTreeMap<port::Num, crossbeam_channel::Receiver<port::Leaving>>,
}

impl Station {
    pub(super) fn new(node: FlexnetNode, now: Instant) -> Self {
        Self::on_ports(node, now, |mac| mac)
    }

    pub(super) fn on_ports(
        node: FlexnetNode,
        now: Instant,
        set: impl Fn(port::Mac) -> port::Mac,
    ) -> Self {
        let own = id(&node.addresses.callsign);
        let versions: BTreeMap<station::Id, Version> =
            node.neighbors.iter().map(|neighbor| (neighbor.at.id, Version::V20)).collect();
        let port = |name| {
            let (wire_tx, wire) = crossbeam_channel::unbounded();
            let mac = port::Mac::for_tests(name, own, wire_tx)
                .with_peer_versions(versions.clone())
                .with_params(
                    NegotiatedParams::v2_0_defaults()
                        .with_max_retries(NonZeroU8::MIN.saturating_add(1)),
                );
            mac.answer(port::Answers {
                address: Some(own),
                layer3: [Owner::Netrom, Owner::Flexnet]
                    .map(|owner| (owner, node.addresses.lowest()))
                    .into(),
                flexnet: Some(node.addresses),
                ..port::Answers::default()
            });
            (Arc::new(set(mac)), wire)
        };
        let [(vhf, vhf_wire), (uhf, uhf_wire)] = ["vhf", "uhf"].map(port);
        let wires = BTreeMap::from([(VHF, vhf_wire), (UHF, uhf_wire)]);
        let ports = Arc::new(BTreeMap::from([(VHF, vhf), (UHF, uhf)]));
        let (switch, asked) = switch::Handle::new(ports, own);
        let (tap_tx, tap) = crossbeam_channel::unbounded();
        let (netrom_tx, netrom) = crossbeam_channel::unbounded();
        let taps = [(Owner::Netrom, netrom_tx.into()), (Owner::Flexnet, tap_tx.into())];
        let taps = switch::Taps(taps.into());
        let switch = switch.with_taps(taps);
        let setup = Setup { switch: switch.clone(), node, neighbors: Vec::new(), tap };
        let (handle, flexnet) = build(setup, now);
        let management = Management::new(switch.clone());
        let links = Stepped::new(now);
        Self { flexnet, handle, switch, netrom, management, asked, links, wires }
    }

    pub(super) fn step(&mut self, now: Instant) {
        for _ in 0..4 {
            for command in self.asked.try_iter() {
                self.management.manage(&mut self.links, command);
            }
            self.links.step(now);
            self.step_flexnet(now);
        }
    }

    fn step_flexnet(&mut self, now: Instant) {
        loop {
            let picked = self.flexnet.poll();
            let idle = matches!(picked, Picked::Nothing);
            assert!(self.flexnet.step(picked, now));
            if idle {
                return;
            }
        }
    }

    pub(super) fn tapped_for_netrom(&self) -> Tapped {
        match self.netrom.try_recv() {
            Ok(FromLink::Frame(tapped)) => tapped,
            other => panic!("a NET/ROM frame, not {other:?}"),
        }
    }

    pub(super) fn sent(&self, port: port::Num) -> Vec<Bytes> {
        self.wires[&port].try_iter().map(|leaving| leaving.frame).collect()
    }
}
