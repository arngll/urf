// SPDX-License-Identifier: ISC

use messages_api::v1;
use urf::packet::wire::Malformed;
use urf_mail::message;

use super::{count, read_area, read_count, read_place};
use crate::message::AreaCounts;

pub fn area_counts(counts: &AreaCounts) -> v1::AreaCounts {
    v1::AreaCounts {
        area: counts.area.to_string(),
        count: count(counts.count),
        new: count(counts.new),
    }
}

pub(crate) fn read_area_counts(counts: &v1::AreaCounts) -> Result<AreaCounts, Malformed> {
    Ok(AreaCounts {
        area: read_area("areas.area", &counts.area)?,
        count: read_count("areas.count", counts.count)?,
        new: read_count("areas.new", counts.new)?,
    })
}

pub fn read_places(places: &[v1::Place]) -> Result<Vec<message::Name>, Malformed> {
    places.iter().map(read_place).collect()
}
