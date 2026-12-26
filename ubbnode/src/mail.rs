// SPDX-License-Identifier: ISC

use urf::station;
use urf_mail::message;

pub(crate) async fn name_as_sent(
    messages: &messagesd_client::message::Handle,
    id: message::Id,
    sender: &station::Callsign,
) -> Option<message::Name> {
    let area = message::Area::sent_by(sender);
    match messages.places(id).await {
        Ok(places) => places.into_iter().find(|place| place.area == area),
        Err(e) => {
            log::warn!("message {id} from {sender} is stored, but its places cannot be read: {e}");
            None
        }
    }
}
