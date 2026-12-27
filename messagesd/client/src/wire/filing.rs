// SPDX-License-Identifier: ISC

use messages_api::v1;
use urf::packet::wire::Malformed;
use urf_mail::message;

use super::{count, entry, read_area, read_count, read_entry, read_number, read_place};
use crate::message::{AreaCounts, AreaListing};

pub fn area_counts(counts: &AreaCounts) -> v1::AreaCounts {
    v1::AreaCounts {
        area: counts.area.path().into(),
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

pub fn area_listing(listing: &AreaListing) -> v1::ListAreaReply {
    v1::ListAreaReply {
        next_number: listing.next_number.get(),
        entries: listing.entries.iter().map(entry).collect(),
    }
}

pub(crate) fn read_area_listing(reply: v1::ListAreaReply) -> Result<AreaListing, Malformed> {
    Ok(AreaListing {
        next_number: read_number("next_number", reply.next_number)?,
        entries: reply.entries.into_iter().map(read_entry).collect::<Result<_, _>>()?,
    })
}

pub fn read_places(places: &[v1::Place]) -> Result<Vec<message::Name>, Malformed> {
    places.iter().map(read_place).collect()
}
