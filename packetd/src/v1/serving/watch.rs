// SPDX-License-Identifier: ISC

use super::*;

fn observed(service: &Service, f: &crate::monitor::Frame, pids: &[u8]) -> Option<v1::Observed> {
    let pid = f.parsed.as_ref().and_then(protocol::ax25::Frame::pid).map(Pid::to_byte);
    if !pids.is_empty() && !pid.is_some_and(|p| pids.contains(&p)) {
        return None;
    }
    let frame = match (&f.parsed, f.src, f.dst) {
        (Some(parsed), Some(src), Some(dst)) => v1::observed::Frame::Ax25(v1::ax25::Frame {
            destination: Some(wire::ax25(dst)),
            source: Some(wire::ax25(src)),
            via: f
                .via
                .iter()
                .map(|&(hop, repeated)| v1::ax25::Digipeater {
                    address: Some(wire::ax25(hop)),
                    repeated,
                })
                .collect(),
            command: parsed.command_response() == protocol::ax25::frame::CommandResponse::Command,
            control: Some(wire::control(parsed.control())),
            modulus: wire::modulus(f.modulus).into(),
            pid: pid.map(u32::from),
            info: parsed.info().to_vec(),
        }),
        _ => v1::observed::Frame::Undecodable(v1::Undecodable {}),
    };
    Some(v1::Observed {
        port: service.port_name(f.port),
        at: Some(wire::timestamp(f.at_unix_ms)),
        direction: if f.transmitted { v1::Direction::Transmitted } else { v1::Direction::Received }
            .into(),
        raw: f.raw.to_vec(),
        frame: Some(frame),
        layer3: None,
    })
}

impl Service {
    pub(super) fn watch(
        &self,
        request: &v1::MonitorRequest,
    ) -> Result<Response<Events<v1::MonitorEvent>>, Status> {
        let ports = request
            .ports
            .iter()
            .enumerate()
            .map(|(at, p)| self.port_named(p, &format!("ports[{at}]")))
            .collect::<Result<Vec<_>, _>>()?;
        let (stations, pids) = match &request.filter {
            Some(v1::monitor_request::Filter::Ax25(ax25)) => (
                wire::stations(&ax25.stations, "ax25.stations")?,
                ax25.pids
                    .iter()
                    .map(|&p| {
                        u8::try_from(p).map_err(|_| wire::malformed("ax25.pids", "not a byte"))
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            _ => (Vec::new(), Vec::new()),
        };
        let (watching, lost) = self.switch.monitor().subscribe_counting(crate::monitor::Filter {
            heard: request.heard,
            frames: request.frames,
            ports: Ports::named(ports),
            protocols: std::collections::BTreeSet::new(),
            stations: stations.into_iter().collect(),
        });
        let service = self.clone();
        let stream = async_stream::stream! {
            let mut watching = watching;
            while let Some(e) = watching.recv().await {
                let count = lost.take();
                if count > 0 {
                    yield Ok(v1::MonitorEvent {
                        event: Some(v1::monitor_event::Event::Dropped(v1::Dropped { count })),
                    });
                }
                let event = match e {
                    crate::monitor::Event::Frame(f) => match observed(&service, &f, &pids) {
                        Some(observed) => v1::monitor_event::Event::Observed(Box::new(observed)),
                        None => continue,
                    },
                    crate::monitor::Event::Heard(h) => v1::monitor_event::Event::Heard(v1::Heard {
                        port: service.port_name(h.port),
                        at: Some(wire::timestamp(h.at_unix_ms)),
                        station: Some(v1::heard::Station::Ax25(wire::ax25(h.station))),
                        digipeated: h.digipeated,
                    }),
                };
                yield Ok(v1::MonitorEvent { event: Some(event) });
            }
        };
        Ok(reply(Box::pin(stream) as Events<v1::MonitorEvent>))
    }
}
