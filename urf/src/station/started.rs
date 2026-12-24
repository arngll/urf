// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use station_api::v1;

use super::Error;

pub fn reply(at: Timestamp) -> v1::StartedReply {
    let at = prost_types::Timestamp { seconds: at.as_second(), nanos: at.subsec_nanosecond() };
    v1::StartedReply { at: Some(at) }
}

pub(super) fn read(reply: &v1::StartedReply) -> Result<Timestamp, Error> {
    let at = reply.at.ok_or(Error::Malformed("time"))?;
    Timestamp::new(at.seconds, at.nanos).map_err(|_| Error::Malformed("time"))
}
