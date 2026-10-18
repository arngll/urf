// SPDX-License-Identifier: ISC

use std::time::Duration;

use urf::station::conference::{Attributes, Conference, Down, Event, Subscription, Topic};
use urf::types::station;

use super::{ClientId, Publisher, Request, Service};

const WITHIN: Duration = Duration::from_secs(5);
const PROBE: Duration = Duration::from_millis(50);

pub(crate) fn publisher() -> Publisher {
    Publisher::bind("tcp://127.0.0.1:*").expect("a loopback publisher")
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
    let caller = station::Id::parse(call).expect("a callsign");
    let conference: Conference = topic.conference();
    let mut subscription =
        Subscription::open(publisher.endpoint(), conference, call).expect("subscribed");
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
    pub(crate) async fn said(&mut self) -> Down {
        loop {
            let down = tokio::time::timeout(WITHIN, self.subscription.next())
                .await
                .expect("a line within five seconds")
                .expect("subscribed");
            if matches!(down.event, Event::Said { .. }) {
                return down;
            }
        }
    }
}
