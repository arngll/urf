// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;

use super::{Error, Handle};
use crate::types::port;

const WAIT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq)]
pub struct Observed {
    pub port: port::Name,
    pub at: Option<jiff::Timestamp>,
    pub transmitted: bool,
    pub raw: Bytes,
    pub frame: Option<v1::ax25::Frame>,
}

pub struct Monitor {
    handle: Handle,
    request: v1::MonitorRequest,
    events: Option<tonic::Streaming<v1::MonitorEvent>>,
}

async fn open(
    handle: &Handle,
    request: &v1::MonitorRequest,
) -> Result<tonic::Streaming<v1::MonitorEvent>, Error> {
    handle
        .retrying(|mut client| {
            let request = request.clone();
            async move { client.monitor(request).await.map(tonic::Response::into_inner) }
        })
        .await
}

impl Monitor {
    pub(super) async fn open(handle: Handle, ports: Vec<port::Name>) -> Result<Self, Error> {
        let request = v1::MonitorRequest {
            heard: false,
            frames: true,
            ports: ports.iter().map(ToString::to_string).collect(),
            filter: None,
        };
        let events = Some(open(&handle, &request).await?);
        Ok(Self { handle, request, events })
    }

    pub async fn next(&mut self) -> Observed {
        loop {
            let Some(events) = self.events.as_mut() else {
                tokio::time::sleep(WAIT).await;
                self.events = open(&self.handle, &self.request).await.ok();
                continue;
            };
            match events.message().await {
                Ok(Some(v1::MonitorEvent {
                    event: Some(v1::monitor_event::Event::Observed(seen)),
                })) => {
                    if let Some(observed) = observed(*seen) {
                        return observed;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => self.events = None,
            }
        }
    }
}

fn observed(seen: v1::Observed) -> Option<Observed> {
    let port = port::Name::parse(&seen.port).map_err(|why| log::warn!("{why}")).ok()?;
    let at = seen.at.as_ref().and_then(|at| jiff::Timestamp::new(at.seconds, at.nanos).ok());
    let frame = match seen.frame {
        Some(v1::observed::Frame::Ax25(frame)) => Some(frame),
        _ => None,
    };
    Some(Observed {
        port,
        at,
        transmitted: seen.direction == v1::Direction::Transmitted as i32,
        raw: Bytes::from(seen.raw),
        frame,
    })
}
