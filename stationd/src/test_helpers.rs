// SPDX-License-Identifier: ISC

use std::sync::Arc;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use urf::mail::forward::{Command, Handle, Rejection};
use urf::types::{message, station};

pub(crate) struct TestStation {
    pub my_id: station::Id,
    pub messages: urf::store::message::Handle,
    pub identity: urf::identity::Local,
    pub auth: urf::auth::AuthService,
}

pub(crate) fn spawn_station() -> (TestStation, CancellationToken) {
    spawn_station_with_config(urf::test_util::test_config())
}

pub(crate) fn spawn_station_with_config(
    config: urf::config::Config,
) -> (TestStation, CancellationToken) {
    let config = Arc::new(config);
    let messages = urf::store::open_stores(&config).expect("open test stores").messages;
    let identity = urf::identity::Local::new(urf::identity::store::Handle::in_memory());
    let auth =
        urf::auth::AuthService::new(urf::auth::Config::from(config.as_ref()), identity.clone());
    let station = TestStation { my_id: config.station.id, messages, identity, auth };
    (station, CancellationToken::new())
}

fn stored(
    messages: &urf::store::message::Handle,
    delivery: urf::mail::Delivery,
) -> Result<message::Id, Rejection> {
    let new = message::New {
        msg_type: delivery.msg_type,
        from: delivery.from,
        dst: delivery.dst,
        bid: delivery.bid,
        subject: delivery.subject,
        created: jiff::Timestamp::now(),
        attachments: delivery.attachments.iter().map(urf::mail::Attachment::descriptor).collect(),
        held: false,
    };
    let data: Vec<Vec<u8>> = delivery.attachments.iter().map(|a| a.data.to_vec()).collect();
    let body = String::from_utf8_lossy(&delivery.body).into_owned();
    Ok(messages.create_message_with_attachments(new, &body, &data)?)
}

pub(crate) fn forward_for(messages: &urf::store::message::Handle) -> Handle {
    let (tx, mut rx) = mpsc::channel(8);
    let messages = messages.clone();
    tokio::spawn(async move {
        while let Some(command) = rx.recv().await {
            match command {
                Command::ReceiveMessage { delivery, reply } => {
                    let _ = reply.send(stored(&messages, delivery));
                }
                Command::RoutePending { reply } => {
                    let _ = reply.send(0);
                }
                _ => {}
            }
        }
    });
    Handle::new(tx)
}
