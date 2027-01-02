// SPDX-License-Identifier: ISC

use std::sync::Arc;

use bytes::Bytes;
use packet_api::v1::{self, ErrorReason};
use protocol::arngll::{Direction, FrameInfo};
use tonic::Status;
use urf::arngll::Protocol;
use urf::packet::link::Mode;
use urf::packet::status;
use urf::packet::wire::Malformed;
use urf::station;
use urf::{arngll, ax25, netrom};
use urf_protocol::ax25::Pid;

use super::{Service, no_such_port};
use crate::api::Number;
use crate::api::names::{Lists, Name, Names};
use crate::port;
use crate::security::NotSent;

fn not_sent(why: &NotSent) -> Status {
    match why {
        NotSent::NoKey(_) => Malformed::new("arngll.destination", why).into(),
        NotSent::Seal(_) => Malformed::new("arngll.payload", why).into(),
        NotSent::Exhausted | NotSent::Storage(_) => {
            status::refused(ErrorReason::NoRoom, why.to_string())
        }
    }
}

struct Leaving {
    port: port::Num,
    mac: Arc<port::Mac>,
}

impl Service {
    fn leaving(
        &self,
        (within, port): (&str, &port::Name),
        mode: Option<Mode>,
        (carried, length): (&str, usize),
    ) -> Result<Leaving, Status> {
        let port_field = format!("{within}port");
        let num = self.port_named(port, &port_field)?;
        let mac = self.0.switch.mac(num).ok_or_else(|| no_such_port(&port_field, port))?;
        if mode.is_some_and(|mode| !mac.described().offers.offers(mode)) {
            let malformed = Malformed::new(&format!("{within}mode"), "the port does not offer it");
            return Err(status::field(ErrorReason::ModeNotOffered, &malformed));
        }
        fits((within, carried), port, mac.link(mode).largest_frame as usize, length)?;
        Ok(Leaving { port: num, mac: Arc::clone(mac) })
    }

    pub(super) fn send_ax25(
        &self,
        client: Number,
        send: &ax25::wire::Send,
    ) -> Result<v1::ax25::Sent, Status> {
        let on = ("ax25.", &send.port);
        let Leaving { port, .. } = self.leaving(on, send.mode, ("info", send.info.len()))?;
        let lists = Lists::Pid(send.pid.into());
        self.ours(client, Name::Ax25 { port, station: send.source.into(), lists })?;
        let (to, from, pid) = (send.destination, send.source, Pid::from(send.pid));
        let frame = urf::ax25::codec::Frame::ui(to, from, &send.via, pid, &send.info);
        self.0.switch.transmit_on_port(port, &frame, send.mode);
        Ok(v1::ax25::Sent {})
    }

    fn holds_source(&self, client: Number, port: port::Num, frame: &urf::monitor::Frame) -> bool {
        let repeated = frame.via.iter().filter(|hop| hop.repeated).map(|hop| hop.id);
        let lists = frame.pid.map_or(Lists::Nothing, |pid| Lists::Pid(pid.into()));
        let bound = |station: station::Id| Name::Ax25 { port, station: station.into(), lists };
        let from = std::iter::once(frame.src).chain(repeated).map(bound);
        let held = if frame.pid.is_some() { Names::held_by } else { Names::holds_any };
        self.holds_one_of(client, from, held)
    }

    fn arngll_leaving(&self, send: &arngll::wire::Send) -> Result<(Leaving, bytes::Bytes), Status> {
        let mode = send.mode.map(Mode::from);
        let leaving = self.leaving(("arngll.", &send.port), mode, ("payload", 0))?;
        let payload = framed(send, Protocol::new(leaving.mac.arngll().protocol))?;
        let largest = usize::from(leaving.mac.largest_arngll_packet().get());
        let given = send.payload.len();
        let most = largest.saturating_sub(payload.len() - given);
        fits(("arngll.", "payload"), &send.port, most, given)?;
        Ok((leaving, payload))
    }

    pub(super) fn sent_from_its_source(
        &self,
        client: Number,
        send: &ax25::wire::SendRaw,
        (within, carried): (&str, &str),
    ) -> Result<port::Num, Status> {
        let ax25::wire::SendRaw { port, frame, mode } = send;
        let length = (carried, frame.info.len());
        let Leaving { port, .. } = self.leaving((within, port), *mode, length)?;
        if !self.holds_source(client, port, frame) {
            return Err(status::refused(
                ErrorReason::SourceNotBound,
                "no endpoint of the client's is the frame's source or has repeated it",
            ));
        }
        Ok(port)
    }

    pub(super) fn send_raw(
        &self,
        client: Number,
        send: &ax25::wire::SendRaw,
    ) -> Result<v1::ax25::Sent, Status> {
        let port = self.sent_from_its_source(client, send, ("ax25_raw.", "frame.info"))?;
        let given = urf::ax25::codec::Frame::from(&send.frame);
        self.0.switch.transmit_on_port(port, &given, send.mode);
        Ok(v1::ax25::Sent {})
    }

    pub(super) async fn send_netrom(
        &self,
        client: Number,
        send: netrom::wire::Send,
    ) -> Result<v1::netrom::Sent, Status> {
        let name = Name::Datagrams { node: send.source, family: send.family };
        if !self.live().names.held_by(client, name) {
            let why = "no endpoint of the client's lists that family at that address";
            return Err(status::refused(ErrorReason::SourceNotBound, why));
        }
        let router = self.0.stack.router().ok_or_else(super::stopping)?;
        let length = send.info.len();
        let sent = router.send_datagram(send.destination, send.family, send.info).await;
        match sent.map_err(|crate::router::NoRouter| super::stopping())? {
            Ok(()) => Ok(v1::netrom::Sent {}),
            Err(crate::router::NotSent::NoRoute) => Err(status::refused(
                ErrorReason::RouteNotFound,
                format!("there is no route to {}", send.destination),
            )),
            Err(crate::router::NotSent::TooLong { most }) => {
                let why = format!(
                    "{length} bytes is more than the {most} of a frame toward {}",
                    send.destination
                );
                Err(status::too_long(&Malformed::new("netrom.info", why), most))
            }
            Err(crate::router::NotSent::NoRoom) => {
                Err(status::refused(ErrorReason::NoRoom, "the link to the first hop is full"))
            }
        }
    }

    fn holds_one_of(
        &self,
        client: Number,
        mut names: impl Iterator<Item = Name>,
        held: fn(&Names, Number, Name) -> bool,
    ) -> bool {
        let live = self.live();
        names.any(|name| held(&live.names, client, name))
    }

    pub(super) async fn send_arngll(
        &self,
        client: Number,
        send: arngll::wire::Send,
    ) -> Result<v1::arngll::Sent, Status> {
        let (Leaving { port, mac }, payload) = self.arngll_leaving(&send)?;
        let source = send.source.ham_addr();
        self.ours(client, Name::Arngll { port, address: source, protocol: send.protocol })?;
        let info = frame_info(&send);
        let (switch, timer) = (&self.0.switch, self.0.ack_timer.as_ref());
        let frame = mac.arngll_from_us(&info, &payload).map_err(|why| not_sent(&why))?;
        let (modulation, framing) = match send.mode {
            Some(arngll::link::Mode { modulation, framing }) => (Some(modulation), framing),
            None => (None, arngll::link::Framing::Hdlc),
        };
        let sent =
            crate::arngll::send(switch, timer, (port, &mac), &frame, modulation, framing).await;
        let sent = sent.map_err(|why| not_sent(&why))?;
        Ok(v1::arngll::Sent { acknowledged: sent.acknowledgment.is_some(), tries: sent.tries })
    }
}

fn fits(
    (within, carried): (&str, &str),
    port: &port::Name,
    most: usize,
    length: usize,
) -> Result<(), Status> {
    if length > most {
        let why = format!("{length} bytes is more than the {most} of a frame on {port}");
        return Err(status::too_long(&Malformed::new(&format!("{within}{carried}"), why), most));
    }
    Ok(())
}

fn framed(send: &arngll::wire::Send, carried: Option<Protocol>) -> Result<Bytes, Status> {
    match send.protocol {
        None => Ok(send.payload.clone()),
        Some(protocol) if carried == Some(Protocol::MULTI) => {
            Ok(Bytes::from(protocol::arngll::beacon::with_protocol(protocol.get(), &send.payload)))
        }
        Some(protocol) if carried == Some(protocol) => Ok(send.payload.clone()),
        Some(protocol) => {
            let why = format!("the network on {} does not carry protocol {protocol}", send.port);
            Err(status::refused(ErrorReason::ProtocolNotOffered, why))
        }
    }
}

fn frame_info(send: &arngll::wire::Send) -> FrameInfo {
    let (source, destination) = (send.source.ham_addr(), send.destination.ham_addr());
    let relay = send.relay.map(|relay| (relay.ham_addr(), Direction::Inbound));
    let acknowledge = send.acknowledge.unwrap_or(destination.is_unicast());
    FrameInfo::data(destination, source, relay).with_ack_requested(acknowledge)
}
