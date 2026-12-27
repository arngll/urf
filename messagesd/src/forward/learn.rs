// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use urf::station;
use urf_mail::message;
use userd_client::{Error, wp};

use crate::r_line;
use crate::wp::message::parse_wp_message;

/// Update WhitePages from a received message's sender.
pub(super) async fn update_wp_from_message(
    wp: &wp::Handle,
    from: &message::Sender,
    body: &[u8],
    horizon: r_line::Horizon,
    now: Timestamp,
) -> Result<(), Error> {
    let taken = |hop: &r_line::Hop, ahead_days| {
        horizon.dated(hop.at, now, ahead_days) == r_line::Dated::Taken
    };
    if let Some(sender) = wp::callsign(from.as_bstr()) {
        let (homebbs, at) = match r_line::origin(body) {
            Some(Ok(hop)) if taken(&hop, r_line::ORIGIN_AHEAD_DAYS) => (Some(hop.bbs), hop.at),
            _ => (None, now),
        };
        let info = wp::UpdateInfo { homebbs, ..Default::default() };
        update(wp, &sender, wp::Type::Guessed, &info, at, now).await?;
    }
    for hop in r_line::read(body).iter().filter(|hop| taken(hop, r_line::HOP_AHEAD_DAYS)) {
        if let Some(bbs) = wp::callsign(hop.callsign()) {
            let info = wp::UpdateInfo { homebbs: Some(hop.bbs.clone()), ..Default::default() };
            update(wp, &bbs, wp::Type::Inferred, &info, hop.at, now).await?;
        }
    }
    Ok(())
}

async fn update(
    wp: &wp::Handle,
    call: &station::Callsign,
    wp_type: wp::Type,
    info: &wp::UpdateInfo,
    dated: Timestamp,
    now: Timestamp,
) -> Result<(), Error> {
    wp.update(call, wp_type, info, dated.min(now)).await.map(drop)
}

pub(super) async fn take_wp_updates(
    wp: &wp::Handle,
    body: &[u8],
    now: Timestamp,
) -> Result<(), Error> {
    let body_str = String::from_utf8_lossy(body);
    for entry in &parse_wp_message(&body_str) {
        let info = wp::UpdateInfo {
            name: (!entry.name.is_empty()).then(|| entry.name.clone()),
            homebbs: entry.homebbs.clone(),
            qth: (!entry.qth.is_empty()).then(|| entry.qth.clone()),
            zip: (!entry.zip.is_empty()).then(|| entry.zip.clone()),
        };
        let dated = entry.timestamp.unwrap_or(now);
        update(wp, &entry.callsign, entry.wp_type, &info, dated, now).await?;
    }
    Ok(())
}
