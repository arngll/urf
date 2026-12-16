// SPDX-License-Identifier: ISC

use std::time::Duration;

use packet_api::v0 as v1;

use super::{Error, Handle, Layer3};
use crate::types::ax25::{Frame, Hop};
use crate::types::{port, station};

const WAIT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Rx,
    Tx,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observed {
    pub port: port::Name,
    pub at: jiff::Timestamp,
    pub direction: Direction,
    pub decoded: Option<Decoded>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub frame: Frame,
    pub layer3: Option<Layer3>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    pub port: port::Name,
    pub at: jiff::Timestamp,
    pub station: station::Id,
    pub via: Vec<Hop>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MonitorEvent {
    Observed(Observed),
    Heard(Heard),
    Dropped(u64),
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
            heard: true,
            frames: true,
            ports: ports.iter().map(ToString::to_string).collect(),
            filter: None,
        };
        let events = Some(open(&handle, &request).await?);
        Ok(Self { handle, request, events })
    }

    pub async fn next(&mut self) -> MonitorEvent {
        loop {
            let Some(events) = self.events.as_mut() else {
                tokio::time::sleep(WAIT).await;
                self.events = open(&self.handle, &self.request).await.ok();
                continue;
            };
            match events.message().await {
                Ok(Some(event)) => match MonitorEvent::try_from(&event) {
                    Ok(event) => return event,
                    Err(why) => log::warn!("a monitor event is malformed: {why}"),
                },
                Ok(None) | Err(_) => self.events = None,
            }
        }
    }
}
