// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use urf::mail::message;
use urf::station;
use urf::store::StoreError;
use userd_client::wp;

use crate::r_line;
use crate::wp::message::parse_wp_message;

/// Update WhitePages from a received message's sender.
pub(super) async fn update_wp_from_message(
    wp: &wp::Handle,
    from: &message::Sender,
    body: &[u8],
    horizon: r_line::Horizon,
    now: Timestamp,
) -> Result<(), StoreError> {
    let taken = |hop: &r_line::Hop, ahead_days| {
        horizon.dated(hop.at, now, ahead_days) == r_line::Dated::Taken
    };
    if let Some(sender) = urf::mail::wp::callsign(from) {
        let (homebbs, at) = match r_line::origin(body) {
            Some(Ok(hop)) if taken(&hop, r_line::ORIGIN_AHEAD_DAYS) => {
                (Some(hop.bbs), hop.at.min(now))
            }
            _ => (None, now),
        };
        update_home_bbs(wp, &sender, urf::mail::wp::Type::Guessed, homebbs, at).await?;
    }
    for hop in r_line::read(body).iter().filter(|hop| taken(hop, r_line::HOP_AHEAD_DAYS)) {
        if let Some(bbs) = urf::mail::wp::callsign(hop.callsign()) {
            let homebbs = Some(hop.bbs.clone());
            update_home_bbs(wp, &bbs, urf::mail::wp::Type::Inferred, homebbs, hop.at.min(now))
                .await?;
        }
    }
    Ok(())
}

async fn update_home_bbs(
    wp: &wp::Handle,
    call: &station::Callsign,
    wp_type: urf::mail::wp::Type,
    homebbs: Option<message::At>,
    at: Timestamp,
) -> Result<(), StoreError> {
    let info = urf::mail::wp::UpdateInfo { homebbs, ..Default::default() };
    told_or_unreachable(call, wp.update(call, wp_type, &info, at).await)
}

fn told_or_unreachable(
    call: &station::Callsign,
    updated: Result<bool, StoreError>,
) -> Result<(), StoreError> {
    match updated {
        Err(e @ StoreError::Userd(_)) => return Err(e),
        Err(e) => log::warn!("WP update for {call}: {e}"),
        Ok(_) => {}
    }
    Ok(())
}

pub(super) async fn take_wp_updates(
    wp: &wp::Handle,
    body: &[u8],
    now: Timestamp,
) -> Result<(), StoreError> {
    let body_str = String::from_utf8_lossy(body);
    for entry in &parse_wp_message(&body_str) {
        let info = urf::mail::wp::UpdateInfo {
            name: (!entry.name.is_empty()).then(|| entry.name.clone()),
            homebbs: entry.homebbs.clone(),
            qth: (!entry.qth.is_empty()).then(|| entry.qth.clone()),
            zip: (!entry.zip.is_empty()).then(|| entry.zip.clone()),
        };
        let at = entry.timestamp.unwrap_or(now);
        told_or_unreachable(
            &entry.callsign,
            wp.update(&entry.callsign, entry.wp_type, &info, at).await,
        )?;
    }
    Ok(())
}
