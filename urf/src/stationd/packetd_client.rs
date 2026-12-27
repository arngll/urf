// SPDX-License-Identifier: ISC

use station_api::v1;

use super::Error;
use crate::station::wire::Client;

pub fn reply(client: Option<Client>) -> v1::PacketdClientReply {
    v1::PacketdClientReply { descriptor: client.map(|client| client.as_ref().to_vec()) }
}

pub(super) fn read(reply: v1::PacketdClientReply) -> Result<Option<Client>, Error> {
    reply
        .descriptor
        .map(|descriptor| Client::new(descriptor.into()).ok_or(Error::Malformed("packetd client")))
        .transpose()
}
