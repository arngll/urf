// SPDX-License-Identifier: ISC

use super::*;

type DatagramEvents = mpsc::Sender<Result<v1::DatagramEvent, Status>>;

fn datagram_event(event: v1::datagram_event::Event) -> v1::DatagramEvent {
    v1::DatagramEvent { event: Some(event) }
}

struct Wanted {
    destination: Option<station::Id>,
    pids: Vec<u8>,
    arngll_destination: Option<urf::types::arngll::HamAddr>,
}

fn wanted(filter: Option<v1::datagram_open::Filter>) -> Result<Wanted, Status> {
    let mut wanted =
        Wanted { destination: None, pids: vec![Pid::NoLayer3.to_byte()], arngll_destination: None };
    match filter {
        Some(v1::datagram_open::Filter::Ax25(ax25)) => {
            wanted.destination = ax25
                .destination
                .as_ref()
                .map(|d| wire::station(Some(d), "ax25.destination"))
                .transpose()?;
            if !ax25.pids.is_empty() {
                wanted.pids = ax25
                    .pids
                    .iter()
                    .map(|&p| {
                        u8::try_from(p).map_err(|_| wire::malformed("ax25.pids", "not a byte"))
                    })
                    .collect::<Result<_, _>>()?;
            }
        }
        Some(v1::datagram_open::Filter::Arngll(arngll)) => {
            wanted.arngll_destination = arngll
                .destination
                .as_ref()
                .map(|d| urf::types::arngll::Address::try_from(d).map(|a| a.ham_addr()))
                .transpose()
                .map_err(|e| wire::malformed("arngll.destination", &e.to_string()))?;
        }
        None => {}
    }
    Ok(wanted)
}

fn received(d: &crate::datagram::Datagram, wanted: &Wanted) -> Option<v1::Received> {
    let protocol = match &d.addressing {
        crate::datagram::Addressing::Ax25 { src, dst, via, pid } => {
            if wanted.destination.is_some_and(|w| w != *dst)
                || !wanted.pids.contains(&pid.to_byte())
            {
                return None;
            }
            v1::received::Protocol::Ax25(v1::ax25::UiFrame {
                source: Some(wire::ax25(*src)),
                destination: Some(wire::ax25(*dst)),
                via: via
                    .iter()
                    .map(|&hop| v1::ax25::Digipeater {
                        address: Some(wire::ax25(hop)),
                        repeated: true,
                    })
                    .collect(),
                pid: u32::from(pid.to_byte()),
                command: true,
                poll: false,
                info: d.payload.to_vec(),
            })
        }
        crate::datagram::Addressing::Arngll { src, dst, relay } => {
            if wanted.arngll_destination.is_some_and(|w| w != *dst) {
                return None;
            }
            let ham =
                |h: &urf::types::arngll::HamAddr| v1::arngll::Address { address: h.to_callsign() };
            v1::received::Protocol::Arngll(v1::arngll::Received {
                source: Some(ham(src)),
                destination: Some(ham(dst)),
                relay: relay.as_ref().map(|(r, _)| ham(r)),
                direction: relay
                    .as_ref()
                    .map_or(v1::arngll::Direction::Unspecified, |(_, d)| match d {
                        protocol::arngll::Direction::Inbound => v1::arngll::Direction::TowardRelay,
                        protocol::arngll::Direction::Outbound => v1::arngll::Direction::FromRelay,
                    })
                    .into(),
                payload: d.payload.to_vec(),
            })
        }
    };
    Some(v1::Received { at: Some(wire::timestamp(d.at_unix_ms)), protocol: Some(protocol) })
}

fn seq(
    n: u32,
    modulus: urf_protocol::ax25::Modulus,
    field: &str,
) -> Result<urf_protocol::ax25::Seq, Status> {
    u8::try_from(n)
        .ok()
        .and_then(|n| urf_protocol::ax25::Seq::new(n, modulus))
        .ok_or_else(|| wire::malformed(field, "not a sequence number at this modulus"))
}

fn unnumbered(
    kind: v1::ax25::unnumbered::Kind,
    pid: Pid,
) -> Result<protocol::ax25::Unnumbered, Status> {
    use protocol::ax25::Unnumbered as U;
    use v1::ax25::unnumbered::Kind as K;
    Ok(match kind {
        K::Sabm => U::Sabm,
        K::Sabme => U::Sabme,
        K::Disc => U::Disc,
        K::Dm => U::Dm,
        K::Ua => U::Ua,
        K::Frmr => U::Frmr,
        K::Ui => U::Ui(pid),
        K::Xid => U::Xid,
        K::Test => U::Test,
        K::Unspecified => return Err(wire::malformed("raw.control.u.kind", "not set")),
    })
}

fn supervisory(
    kind: v1::ax25::supervisory::Kind,
) -> Result<urf_protocol::ax25::SupervisoryKind, Status> {
    use urf_protocol::ax25::SupervisoryKind as S;
    use v1::ax25::supervisory::Kind as K;
    Ok(match kind {
        K::Rr => S::Rr,
        K::Rnr => S::Rnr,
        K::Rej => S::Rej,
        K::Srej => S::Srej,
        K::Unspecified => return Err(wire::malformed("raw.control.s.kind", "not set")),
    })
}

fn modulus(frame: &v1::ax25::Frame) -> Result<urf_protocol::ax25::Modulus, Status> {
    match frame.modulus() {
        v1::ax25::Modulus::Modulus8 => Ok(urf_protocol::ax25::Modulus::Mod8),
        v1::ax25::Modulus::Modulus128 => Ok(urf_protocol::ax25::Modulus::Mod128),
        v1::ax25::Modulus::Unspecified => {
            Err(wire::malformed("raw.modulus", "required for I and S frames"))
        }
    }
}

fn hops(frame: &v1::ax25::Frame) -> Result<Vec<(station::Id, bool)>, Status> {
    frame
        .via
        .iter()
        .enumerate()
        .map(|(at, d)| {
            Ok((wire::station(d.address.as_ref(), &format!("raw.via[{at}]"))?, d.repeated))
        })
        .collect()
}

fn control(
    frame: &v1::ax25::Frame,
    destination: station::Id,
    source: station::Id,
    pid: Pid,
) -> Result<protocol::ax25::Frame, Status> {
    use urf_protocol::ax25::{Final, Poll};
    let poll = |p: bool| if p { Poll::Poll } else { Poll::NoPoll };
    let fin = |f: bool| if f { Final::Final } else { Final::NotFinal };
    let info = Bytes::copy_from_slice(&frame.info);
    Ok(match frame.control.as_ref().and_then(|c| c.kind.as_ref()) {
        Some(v1::ax25::control::Kind::I(i)) => {
            let m = modulus(frame)?;
            protocol::ax25::Frame::command_i(
                destination,
                source,
                seq(i.ns, m, "raw.control.i.ns")?,
                seq(i.nr, m, "raw.control.i.nr")?,
                poll(i.poll),
                pid,
                info,
            )
        }
        Some(v1::ax25::control::Kind::S(s)) => {
            let nr = seq(s.nr, modulus(frame)?, "raw.control.s.nr")?;
            if frame.command {
                protocol::ax25::Frame::command_s(
                    destination,
                    source,
                    supervisory(s.kind())?,
                    nr,
                    poll(s.poll_final),
                )
            } else {
                protocol::ax25::Frame::response_s(
                    destination,
                    source,
                    supervisory(s.kind())?,
                    nr,
                    fin(s.poll_final),
                )
            }
        }
        Some(v1::ax25::control::Kind::U(u)) => {
            let kind = unnumbered(u.kind(), pid)?;
            let built = if frame.command {
                protocol::ax25::Frame::command_u(destination, source, kind, poll(u.poll_final))
            } else {
                protocol::ax25::Frame::response_u(destination, source, kind, fin(u.poll_final))
            };
            built.with_info(info)
        }
        None => return Err(wire::malformed("raw.control", "not set")),
    })
}

fn raw_frame(frame: &v1::ax25::Frame, bound: station::Id) -> Result<Bytes, Status> {
    let destination = wire::station(frame.destination.as_ref(), "raw.destination")?;
    let source = wire::station(frame.source.as_ref(), "raw.source")?;
    let hops = hops(frame)?;
    if source != bound && !hops.iter().any(|&(hop, repeated)| hop == bound && repeated) {
        return Err(status(
            tonic::Code::InvalidArgument,
            v1::ErrorReason::SourceNotBound,
            "the bound address is neither the source nor a repeated digipeater",
        ));
    }
    let pid = match frame.pid {
        None => Pid::NoLayer3,
        Some(p) => {
            Pid::from_byte(u8::try_from(p).map_err(|_| wire::malformed("raw.pid", "not a byte"))?)
        }
    };
    let mut built = control(frame, destination, source, pid)?;
    built.along(&hops);
    Ok(built.encode())
}

impl Service {
    pub(super) fn datagrams(
        &self,
        port: port::Id,
        address: BoundAddress,
        filter: Option<v1::datagram_open::Filter>,
        mut ups: Streaming<v1::DatagramUp>,
    ) -> Result<Response<Events<v1::DatagramEvent>>, Status> {
        let wanted = wanted(filter)?;
        let protocol = match address {
            BoundAddress::Ax25(_) => crate::datagram::Protocol::Ax25Ui,
            BoundAddress::Arngll(_) => crate::datagram::Protocol::Arngll,
        };
        let (heard, lost) = self.switch.datagrams().subscribe_counting(crate::datagram::Filter {
            protocols: std::iter::once(protocol).collect(),
            ports: Ports::named([port]),
        });
        let (tx, rx) = mpsc::channel(crate::session::UP_CAPACITY);
        let _ = tx.try_send(Ok(datagram_event(v1::datagram_event::Event::Opened(v1::Opened {}))));
        let hearing = tx.clone();
        tokio::spawn(async move {
            let mut heard = tokio_stream::wrappers::ReceiverStream::new(heard);
            while let Some(d) = heard.next().await {
                let count = lost.take();
                if count > 0
                    && hearing
                        .send(Ok(datagram_event(v1::datagram_event::Event::Dropped(v1::Dropped {
                            count,
                        }))))
                        .await
                        .is_err()
                {
                    return;
                }
                if let Some(received) = received(&d, &wanted)
                    && hearing
                        .send(Ok(datagram_event(v1::datagram_event::Event::Received(received))))
                        .await
                        .is_err()
                {
                    return;
                }
            }
        });
        let service = self.clone();
        tokio::spawn(async move {
            while let Some(Ok(v1::DatagramUp { message: Some(message) })) = ups.next().await {
                let v1::datagram_up::Message::Send(send) = message else { continue };
                if let Err(status) = service.send(port, address, send, &tx).await {
                    let _ = tx.send(Err(status)).await;
                    return;
                }
            }
        });
        Ok(reply(events(rx)))
    }

    async fn send(
        &self,
        port: port::Id,
        address: BoundAddress,
        send: v1::DatagramSend,
        events: &DatagramEvents,
    ) -> Result<(), Status> {
        let sent = match (send.message, address) {
            (Some(v1::datagram_send::Message::Ui(ui)), BoundAddress::Ax25(source)) => {
                let destination = wire::station(ui.destination.as_ref(), "ui.destination")?;
                let via = ui
                    .via
                    .iter()
                    .enumerate()
                    .map(|(at, d)| wire::station(d.address.as_ref(), &format!("ui.via[{at}]")))
                    .collect::<Result<Vec<_>, _>>()?;
                let pid =
                    u8::try_from(ui.pid).map_err(|_| wire::malformed("ui.pid", "not a byte"))?;
                if matches!(pid, 0x01 | 0x08 | 0xCF) {
                    return Err(wire::malformed("ui.pid", "a PID the implementation owns"));
                }
                let frame = protocol::ax25::Frame::ui(
                    destination,
                    source,
                    &via,
                    Pid::from_byte(pid),
                    &ui.info,
                )
                .encode();
                self.switch.transmit_on_port(port, frame);
                v1::sent::Protocol::Ax25(v1::ax25::Sent {})
            }
            (Some(v1::datagram_send::Message::Arngll(arngll)), BoundAddress::Arngll(source)) => {
                let (acknowledged, tries) = self.send_arngll(port, source, &arngll).await?;
                v1::sent::Protocol::Arngll(v1::arngll::Sent { acknowledged, tries })
            }
            (Some(v1::datagram_send::Message::Raw(frame)), BoundAddress::Ax25(bound)) => {
                self.switch.transmit_on_port(port, raw_frame(&frame, bound)?);
                v1::sent::Protocol::Ax25(v1::ax25::Sent {})
            }
            _ => return Err(wire::malformed("send", "not of the bound address's protocol")),
        };
        let _ = events
            .send(Ok(datagram_event(v1::datagram_event::Event::Sent(v1::Sent {
                sequence: send.sequence,
                protocol: Some(sent),
            }))))
            .await;
        Ok(())
    }

    async fn send_arngll(
        &self,
        port: port::Id,
        source: urf::types::arngll::HamAddr,
        send: &v1::arngll::Send,
    ) -> Result<(bool, u32), Status> {
        let ham = |a: Option<&v1::arngll::Address>, field: &str| {
            let a = a.ok_or_else(|| wire::malformed(field, "not set"))?;
            urf::types::arngll::Address::try_from(a)
                .map(|a| a.ham_addr())
                .map_err(|e| wire::malformed(field, &e.to_string()))
        };
        let mac = self.switch.mac(port).ok_or_else(|| wire::malformed("port", "gone"))?.clone();
        let destination = ham(send.destination.as_ref(), "arngll.destination")?;
        let relay = send
            .relay
            .as_ref()
            .map(|r| ham(Some(r), "arngll.relay"))
            .transpose()?
            .map(|r| (r, protocol::arngll::Direction::Inbound));
        let ack = send.acknowledge.unwrap_or(destination.is_unicast());
        let info =
            protocol::arngll::FrameInfo::data(destination, source, relay).with_ack_requested(ack);
        let sealed = || {
            mac.arngll_frame(&info, &send.payload)
                .map_err(|e| Status::failed_precondition(e.to_string()))
        };
        let Some(from) = protocol::arngll::relay::acknowledger(&info) else {
            self.switch.transmit_on_port(port, sealed()?);
            return Ok((false, 1));
        };
        let mut transmit = protocol::arngll::retry::Transmit::first(mac.arngll().retry);
        loop {
            let frame = sealed()?;
            let ack = protocol::arngll::relay::Ack {
                acs: protocol::arngll::relay::acknowledgment(&frame),
                from,
            };
            let awaited = self.switch.acks().expect(port, ack);
            self.switch.transmit_on_port(port, frame);
            let awaiting = transmit.sent();
            tokio::select! {
                biased;
                Ok(()) = awaited => {
                    let tries = awaiting.acknowledged();
                    info!(port = %port, from = %from.to_callsign(), tries = tries.get(),
                        "ARNGLL: acknowledged");
                    return Ok((true, tries.get()));
                }
                () = self.ack_timer.elapse(awaiting.ack_timeout()) => {}
            }
            self.switch.acks().forget(port, ack);
            match awaiting.expired() {
                protocol::arngll::retry::Expired::Again(again) => transmit = again,
                protocol::arngll::retry::Expired::GaveUp { tries } => {
                    return Ok((false, tries.get()));
                }
            }
        }
    }
}
