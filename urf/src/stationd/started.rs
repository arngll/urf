// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use station_api::v1;

use super::Error;
use crate::time;

pub fn reply(at: Timestamp) -> v1::StartedReply {
    v1::StartedReply { at: Some(time::wire_timestamp(at)) }
}

pub(super) fn read(reply: &v1::StartedReply) -> Result<Timestamp, Error> {
    let at = reply.at.ok_or(Error::Malformed("time"))?;
    time::timestamp(&at).map_err(|_| Error::Malformed("time"))
}
