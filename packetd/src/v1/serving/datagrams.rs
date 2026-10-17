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
        Wanted { destination: None, pids: vec![u8::from(Pid::NoLayer3)], arngll_destination: None };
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
                || !wanted.pids.contains(&u8::from(*pid))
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
                pid: u32::from(u8::from(*pid)),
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

fn raw_frame(frame: &v1::ax25::Frame, bound: station::Id) -> Result<Bytes, Status> {
    let frame = urf::packet::Frame::try_from(frame)
        .map_err(|e| wire::malformed(&format!("raw.{}", e.field()), &e.to_string()))?;
    if frame.src != bound && !frame.via.iter().any(|hop| hop.id == bound && hop.repeated) {
        return Err(status(
            tonic::Code::InvalidArgument,
            v1::ErrorReason::SourceNotBound,
            "the bound address is neither the source nor a repeated digipeater",
        ));
    }
    let hops: Vec<_> = frame.via.iter().map(|hop| (hop.id, hop.repeated)).collect();
    let mut built = protocol::ax25::Frame::new(
        frame.dst,
        frame.src,
        frame.control,
        frame.pid.unwrap_or(Pid::NoLayer3),
        frame.info,
    );
    built.along(&hops);
    Ok(built.encode())
}

impl Service {
    pub(super) fn datagrams(
        &self,
        port: port::Num,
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
        port: port::Num,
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
                let pid = urf::packet::ClientPid::try_from(ui.pid)
                    .map_err(|e| wire::malformed("ui.pid", &e.to_string()))?;
                let frame =
                    protocol::ax25::Frame::ui(destination, source, &via, Pid::from(pid), &ui.info)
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
        port: port::Num,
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
