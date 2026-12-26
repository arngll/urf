// SPDX-License-Identifier: ISC

use messagesd::store::Stores;
use messagesd::test_util::{Served, served};
use urf_mail::message::{New, Type};

pub fn stored(stores: &Stores, msg_type: Type, to: &str, body: &str) {
    let new = New {
        msg_type,
        from: urf_mail::message::testing::originator("W1AW"),
        dst: urf_mail::message::testing::station(to, ""),
        bid: None,
        subject: "x".into(),
        created: jiff::Timestamp::UNIX_EPOCH,
        attachments: Vec::new(),
        held: false,
    };
    stores.messages.create_message(new, body).unwrap();
}

pub fn filed() -> Served {
    let served = served();
    stored(&served.stores, Type::Personal, "K1ABC", "their secret");
    stored(&served.stores, Type::Bulletin, "WX", "weather");
    served
}
