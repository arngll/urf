// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use messagesd_client::forward::{self, Rejection};
use urf::station;
use urf_mail::message;

pub fn of(
    origin: message::Origin,
    node: &station::Id,
    from: &message::Originator,
    dst: &message::Destination,
    received_at: Timestamp,
    message_id: Option<&str>,
) -> message::Bid {
    let message::Columns { to, at } = dst.columns();
    let message_id_or_arrival =
        message_id.map_or_else(|| received_at.as_millisecond().to_string(), str::to_owned);
    message::Bid::hashed(
        origin,
        &[
            node.to_string().as_bytes(),
            from.to_string().as_bytes(),
            to.as_bytes(),
            at.as_bytes(),
            message_id_or_arrival.as_bytes(),
        ],
    )
}

pub async fn stored(
    forward: &forward::Handle,
    delivery: urf_mail::Delivery,
) -> Result<(), Rejection> {
    match forward.receive_message(delivery).await {
        Ok(_) | Err(Rejection::DuplicateBid(_)) => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use urf::station;
    use urf_mail::message::testing::{originator, station as to};
    use urf_mail::message::{self, Origin};

    use super::*;

    const ARRIVED: Timestamp = Timestamp::constant(1_700_000_000, 500_000_000);
    const A_MILLISECOND_LATER: Timestamp = Timestamp::constant(1_700_000_000, 501_000_000);

    fn node() -> station::Id {
        station::Id::parse("N7LEM").unwrap()
    }

    #[test]
    fn a_message_sent_again_with_its_message_id_has_the_bid_it_had() {
        for received_at in [ARRIVED, A_MILLISECOND_LATER] {
            let bid = of(
                Origin::Smtp,
                &node(),
                &originator("SYSOP"),
                &to("VK2DOT", ""),
                received_at,
                Some("one@client.example"),
            );
            assert_eq!(bid.as_str(), "SMTP2CC49Q33");
        }
    }

    #[test]
    fn a_message_without_a_message_id_has_a_bid_from_the_millisecond_it_arrived() {
        let from = originator("K1ABC");
        let dst = to("W1AW", "W1AW.NOAM");
        let bid = |received_at| of(Origin::Smtp, &node(), &from, &dst, received_at, None);
        assert_eq!(bid(ARRIVED).as_str(), "SMTP52SA1N5X");
        assert_eq!(bid(A_MILLISECOND_LATER).as_str(), "SMTP3DFKWJ8H");
    }

    #[test]
    fn each_destination_of_a_message_has_a_bid_of_its_own() {
        let bid = |category: &str| {
            let from = originator("SYSOP");
            let message_id = Some("one@client.example");
            of(Origin::Nntp, &node(), &from, &to(category, ""), ARRIVED, message_id)
        };
        assert_eq!(bid("WX").as_str(), "NNTPA33VP9Z9");
        assert_eq!(bid("ALL").as_str(), "NNTPQTY1V731");
    }
}
