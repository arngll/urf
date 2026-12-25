// SPDX-License-Identifier: ISC

use messagesd_client::message;
use urf::mail::message::{New, Type};

pub async fn stored(store: &message::Handle, msg_type: Type, to: &str, body: &str) {
    let new = New {
        msg_type,
        from: "W1AW".into(),
        dst: urf::mail::message::testing::station(to, ""),
        subject: "x".into(),
        created: jiff::Timestamp::UNIX_EPOCH,
        ..Default::default()
    };
    store.create_message(new, body).await.unwrap();
}

pub async fn filed() -> message::Handle {
    let store = messagesd::test_util::served().client.messages;
    stored(&store, Type::Personal, "K1ABC", "their secret").await;
    stored(&store, Type::Bulletin, "WX", "weather").await;
    store
}
