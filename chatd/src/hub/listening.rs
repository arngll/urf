// SPDX-License-Identifier: ISC

use std::time::Duration;

use chatd_client::conference::{Attributes, Conference, Down, Event, Subscription, Topic};
use urf::station;

use super::{ClientId, Publisher, Request, Service};

const PROBE: Duration = Duration::from_millis(50);

pub(crate) async fn publisher() -> (tempfile::TempDir, Publisher) {
    let directory = tempfile::tempdir().expect("a directory for the socket");
    let path = directory.path().join("conferences.sock");
    let publisher = Publisher::bind(&path).await.expect("a place to publish");
    (directory, publisher)
}

pub(crate) struct Listener {
    pub(crate) client: ClientId,
    subscription: Subscription,
}

pub(crate) async fn member(
    service: &Service,
    publisher: &Publisher,
    topic: &Topic,
    call: &str,
    attributes: Attributes,
) -> Listener {
    let caller = call.parse::<station::Id>().expect("an address");
    let conference: Conference = topic.conference();
    let mut subscription =
        Subscription::open(publisher.endpoint(), conference, call).await.expect("subscribed");
    let client = service.seat(caller).await.expect("seated");
    service.join(client, topic.clone(), attributes.clone()).await.expect("joined");
    loop {
        let probe =
            Request::Update { client, topic: topic.clone(), attributes: attributes.clone() };
        service.send(probe).await;
        let heard = tokio::time::timeout(PROBE, subscription.next()).await;
        if let Ok(Some(Down { event: Event::Changed { member, .. }, .. })) = heard
            && member.callsign == call
        {
            return Listener { client, subscription };
        }
    }
}

impl Listener {
    pub(crate) async fn arrived(&mut self, address: &str) {
        loop {
            let down = self.subscription.next().await.expect("subscribed");
            if let Event::Arrived { member, .. } = down.event
                && member.callsign == address
            {
                return;
            }
        }
    }

    pub(crate) async fn said(&mut self) -> Down {
        loop {
            let down = self.subscription.next().await.expect("subscribed");
            if matches!(down.event, Event::Said { .. }) {
                return down;
            }
        }
    }
}
