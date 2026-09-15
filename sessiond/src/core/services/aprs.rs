// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! APRS CSP task and handle.
//!
//! The APRS engine runs as an independent task that exclusively owns the
//! [`Engine`].  All queries (HTTP routes, node commands) go through the
//! [`AprsHandle`], which sends typed commands over an `mpsc` channel and
//! receives replies via `oneshot` channels.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::aprs::engine::{Action, Engine};
use crate::types::{port, station};

use crate::core::transport::{Connector, Datagram};

/// Channel capacity for the APRS command mailbox.
const APRS_CHANNEL_CAPACITY: usize = 64;

/// A station overview entry returned by [`AprsHandle::query_overview`].
#[derive(Debug, Clone)]
pub struct OverviewEntry {
    /// Station callsign.
    pub call: String,
    /// Position as a formatted string (e.g., "41.7147, -72.7272"), or "n/a".
    pub position: String,
    /// Number of packets received.
    pub packet_count: u32,
    /// Port the station was last heard on.
    pub last_port: u16,
    /// Last comment text.
    pub comment: String,
}

/// A station list entry with symbol and timing data.
#[derive(Debug, Clone)]
pub struct StationListEntry {
    /// Station callsign.
    pub call: String,
    /// Human-readable symbol name.
    pub symbol_name: String,
    /// APRS symbol table character (`/` or `\`).
    pub symbol_table: char,
    /// APRS symbol code character.
    pub symbol_code: char,
    /// Latitude, if known.
    pub lat: Option<f64>,
    /// Longitude, if known.
    pub lon: Option<f64>,
    /// Formatted "last heard" string (e.g., "5m ago").
    pub last_heard: String,
    /// Number of packets received.
    pub packet_count: u32,
    /// Last comment text.
    pub comment: String,
}

/// Detailed information for a single station.
#[derive(Debug, Clone)]
pub struct StationDetail {
    /// Station callsign.
    pub call: String,
    /// Latitude, if known.
    pub lat: Option<f64>,
    /// Longitude, if known.
    pub lon: Option<f64>,
    /// Last comment text.
    pub comment: String,
    /// Number of packets received.
    pub packet_count: u32,
    /// Port the station was last heard on.
    pub last_port: u16,
    /// Formatted "last heard" string (e.g., "5m ago").
    pub last_heard: String,
    /// Weather summary, if available.
    pub weather: Option<String>,
    /// Digipeater path.
    pub path: Vec<String>,
}

/// A position track entry.
#[derive(Debug, Clone)]
pub struct TrackEntry {
    /// Formatted time string.
    pub time: String,
    /// Latitude.
    pub lat: f64,
    /// Longitude.
    pub lon: f64,
}

/// An APRS data export entry (for the text export endpoint).
#[derive(Debug, Clone)]
pub struct DataExportEntry {
    /// Station callsign.
    pub call: String,
    /// Latitude.
    pub lat: f64,
    /// Longitude.
    pub lon: f64,
    /// Last comment text.
    pub comment: String,
}

/// An APRS data entry for the APRS command (station count + top 20).
#[derive(Debug, Clone)]
pub struct AprsCommandData {
    /// Total tracked station count.
    pub station_count: usize,
    /// Pending message count.
    pub messages_pending: usize,
    /// Top 20 stations sorted by last heard.
    pub stations: Vec<AprsCommandStation>,
}

/// An individual station entry for the APRS command output.
#[derive(Debug, Clone)]
pub struct AprsCommandStation {
    /// Station callsign.
    pub call: String,
    /// Position (lat, lon), if known.
    pub pos: Option<(f64, f64)>,
    /// Packet count.
    pub packet_count: u32,
    /// Last port heard on.
    pub last_port: u16,
}

/// Commands sent to the APRS task via [`AprsHandle`].
enum AprsCommand {
    /// Station overview (top N sorted by last heard).
    Overview { reply: oneshot::Sender<Vec<OverviewEntry>> },
    /// Full station list with symbol/timing data.
    StationList { filter: Option<String>, reply: oneshot::Sender<Vec<StationListEntry>> },
    /// Details for a single station.
    StationDetail { call: String, reply: oneshot::Sender<Option<StationDetail>> },
    /// Position track for a single station.
    Track { call: String, reply: oneshot::Sender<Vec<TrackEntry>> },
    /// All station data for text export.
    DataExport { reply: oneshot::Sender<Vec<DataExportEntry>> },
    /// Data for the APRS node command.
    CommandData { reply: oneshot::Sender<AprsCommandData> },
    /// Inbound TNC2 line received from APRS-IS.
    IsLine(String),
}

/// Cloneable handle for querying the APRS task.
#[derive(Clone)]
pub struct AprsHandle {
    tx: mpsc::Sender<AprsCommand>,
}

impl AprsHandle {
    /// Query the station overview (up to 200 stations, sorted by last heard).
    pub async fn query_overview(&self) -> Option<Vec<OverviewEntry>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(AprsCommand::Overview { reply }).await.ok()?;
        rx.await.ok()
    }

    /// Query the full station list with optional grid-square filter.
    pub async fn query_station_list(
        &self,
        filter: Option<String>,
    ) -> Option<Vec<StationListEntry>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(AprsCommand::StationList { filter, reply }).await.ok()?;
        rx.await.ok()
    }

    /// Query details for a single station by callsign.
    pub async fn query_station_detail(&self, call: String) -> Option<Option<StationDetail>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(AprsCommand::StationDetail { call, reply }).await.ok()?;
        rx.await.ok()
    }

    /// Query position track for a station.
    pub async fn query_track(&self, call: String) -> Option<Vec<TrackEntry>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(AprsCommand::Track { call, reply }).await.ok()?;
        rx.await.ok()
    }

    /// Query all station data for the text export endpoint.
    pub async fn query_data_export(&self) -> Option<Vec<DataExportEntry>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(AprsCommand::DataExport { reply }).await.ok()?;
        rx.await.ok()
    }

    /// Query data for the APRS node command.
    pub async fn query_command_data(&self) -> Option<AprsCommandData> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(AprsCommand::CommandData { reply }).await.ok()?;
        rx.await.ok()
    }

    /// Feed an inbound TNC2 line from the APRS-IS server into the engine.
    pub fn send_is_line(&self, line: String) {
        let _ = self.tx.try_send(AprsCommand::IsLine(line));
    }
}

/// Spawn the APRS task and return a handle.
///
/// The task exclusively owns the [`Engine`] and services both the 1 Hz
/// tick (beacons, aging, message retries) and query commands from callers.
/// RF transmission goes through the protocol-engine [`Connector`].
pub fn spawn(
    engine: Engine,
    connector: Arc<dyn Connector>,
    aprs_is_tx: Option<mpsc::Sender<String>>,
    datagrams: broadcast::Receiver<Datagram>,
    cancel: CancellationToken,
) -> AprsHandle {
    let (tx, rx) = mpsc::channel(APRS_CHANNEL_CAPACITY);
    tokio::spawn(run_aprs_task(engine, connector, aprs_is_tx, rx, Some(datagrams), cancel));
    AprsHandle { tx }
}

async fn overheard(
    datagrams: &mut Option<broadcast::Receiver<Datagram>>,
) -> Result<Datagram, broadcast::error::RecvError> {
    match datagrams {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Format the elapsed time since `last_heard` as a human-readable string.
fn format_elapsed(now: u64, last_heard: u64) -> String {
    let diff = now.saturating_sub(last_heard);
    if diff < 60 {
        format!("{diff}s ago")
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else {
        format!("{}h {}m ago", diff / 3600, (diff % 3600) / 60)
    }
}

/// Get the current Unix timestamp.
fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Build overview entries from the engine's station database.
fn build_overview(engine: &Engine) -> Vec<OverviewEntry> {
    let mut stations: Vec<_> = engine.stations.iter().collect();
    stations.sort_by_key(|s| std::cmp::Reverse(s.last_heard));
    stations
        .iter()
        .take(200)
        .map(|st| {
            let position = match &st.pos {
                Some(p) => format!("{:.4}, {:.4}", p.lat, p.lon),
                None => "n/a".to_string(),
            };
            OverviewEntry {
                call: st.call.clone(),
                position,
                packet_count: st.packet_count,
                last_port: st.last_port,
                comment: st.last_comment.clone(),
            }
        })
        .collect()
}

/// Build station list entries from the engine's station database.
fn build_station_list(engine: &Engine, filter: Option<&str>) -> Vec<StationListEntry> {
    let now = unix_now();
    let stations = engine.stations.all_stations();
    stations
        .iter()
        .filter(|st| {
            if let Some(grid) = filter {
                if let Some(ref pos) = st.pos {
                    let g = lat_lon_to_grid(pos.lat, pos.lon);
                    g.starts_with(grid)
                } else {
                    false
                }
            } else {
                true
            }
        })
        .map(|st| {
            let last_heard = format_elapsed(now, st.last_heard);
            let sym_name = st
                .symbol
                .map(|s| crate::aprs::symbol::symbol_name(s.table, s.code))
                .unwrap_or("Unknown");
            let (sym_table, sym_code) =
                st.symbol.map(|s| (s.table as char, s.code as char)).unwrap_or(('/', ' '));
            StationListEntry {
                call: st.call.clone(),
                symbol_name: sym_name.to_string(),
                symbol_table: sym_table,
                symbol_code: sym_code,
                lat: st.pos.as_ref().map(|p| p.lat),
                lon: st.pos.as_ref().map(|p| p.lon),
                last_heard,
                packet_count: st.packet_count,
                comment: st.last_comment.clone(),
            }
        })
        .collect()
}

/// Look up a single station and build its detail.
fn build_station_detail(engine: &Engine, call: &str) -> Option<StationDetail> {
    let st = engine.stations.get(call)?;
    let now = unix_now();
    Some(StationDetail {
        call: st.call.clone(),
        lat: st.pos.as_ref().map(|p| p.lat),
        lon: st.pos.as_ref().map(|p| p.lon),
        comment: st.last_comment.clone(),
        packet_count: st.packet_count,
        last_port: st.last_port,
        last_heard: format_elapsed(now, st.last_heard),
        weather: None,
        path: Vec::new(),
    })
}

/// Build position track entries for a station.
fn build_track(engine: &Engine, call: &str) -> Vec<TrackEntry> {
    let Some(st) = engine.stations.get(call) else {
        return Vec::new();
    };
    st.position_history
        .iter()
        .rev()
        .map(|(ts, pos)| {
            let time_of_day = ts % 86400;
            let hours = time_of_day / 3600;
            let minutes = (time_of_day % 3600) / 60;
            TrackEntry { time: format!("{hours:02}:{minutes:02} UTC"), lat: pos.lat, lon: pos.lon }
        })
        .collect()
}

/// Build data export entries (all stations, for text export).
fn build_data_export(engine: &Engine) -> Vec<DataExportEntry> {
    engine
        .stations
        .iter()
        .filter_map(|st| {
            let pos = st.pos.as_ref()?;
            Some(DataExportEntry {
                call: st.call.clone(),
                lat: pos.lat,
                lon: pos.lon,
                comment: st.last_comment.clone(),
            })
        })
        .collect()
}

/// Build command data (for the `APRS` node command).
fn build_command_data(engine: &Engine) -> AprsCommandData {
    let mut stations: Vec<_> = engine.stations.iter().collect();
    stations.sort_by_key(|s| std::cmp::Reverse(s.last_heard));
    let top = stations
        .iter()
        .take(20)
        .map(|st| AprsCommandStation {
            call: st.call.clone(),
            pos: st.pos.as_ref().map(|p| (p.lat, p.lon)),
            packet_count: st.packet_count,
            last_port: st.last_port,
        })
        .collect();
    AprsCommandData {
        station_count: engine.station_count(),
        messages_pending: engine.messages.pending_count(),
        stations: top,
    }
}

/// Dispatch actions produced by the engine to the IO layer.
async fn dispatch_actions(
    actions: Vec<Action>,
    src: &str,
    dst: &str,
    connector: &dyn Connector,
    aprs_is_tx: &Option<mpsc::Sender<String>>,
) {
    for action in actions {
        match action {
            Action::SendToIs { line } => {
                if let Some(tx) = aprs_is_tx
                    && tx.try_send(line).is_err()
                {
                    log::warn!("APRS-IS: channel full, line dropped");
                }
            }
            Action::TransmitRf { port, info } => {
                let ports = connector.ports();
                let Some(port_num) = port::Num::new(port).filter(|p| ports.contains_key(p)) else {
                    log::debug!("APRS RF: port {port} not offered by the engine");
                    continue;
                };
                let Ok(src_id) = station::Id::parse(src) else {
                    log::warn!("APRS RF: invalid source callsign {src:?}");
                    continue;
                };
                let Ok(dst_id) = station::Id::parse(dst) else {
                    log::warn!("APRS RF: invalid dst {dst:?}");
                    continue;
                };
                if let Err(e) =
                    connector.send_ui(port_num, src_id, dst_id, &[], Bytes::from(info)).await
                {
                    log::debug!("APRS RF transmit failed: {e}");
                }
            }
            _ => {}
        }
    }
}

/// Run the APRS task.
///
/// Owns the engine exclusively.  Services both the 1 Hz tick and command
/// queries from the handle.
async fn run_aprs_task(
    mut engine: Engine,
    connector: Arc<dyn Connector>,
    aprs_is_tx: Option<mpsc::Sender<String>>,
    mut cmd_rx: mpsc::Receiver<AprsCommand>,
    mut datagrams: Option<broadcast::Receiver<Datagram>>,
    cancel: CancellationToken,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.tick().await;

    loop {
        tokio::select! {
            biased;

            _ = cancel.cancelled() => break,

            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    AprsCommand::Overview { reply } => {
                        let _ = reply.send(build_overview(&engine));
                    }
                    AprsCommand::StationList { filter, reply } => {
                        let _ = reply.send(build_station_list(&engine, filter.as_deref()));
                    }
                    AprsCommand::StationDetail { call, reply } => {
                        let _ = reply.send(build_station_detail(&engine, &call));
                    }
                    AprsCommand::Track { call, reply } => {
                        let _ = reply.send(build_track(&engine, &call));
                    }
                    AprsCommand::DataExport { reply } => {
                        let _ = reply.send(build_data_export(&engine));
                    }
                    AprsCommand::CommandData { reply } => {
                        let _ = reply.send(build_command_data(&engine));
                    }
                    AprsCommand::IsLine(line) => {
                        let now = unix_now();
                        let cfg = engine.config();
                        let src = cfg.call.clone();
                        let dst = cfg.dst.clone();
                        let actions = engine.process_is_packet(&line, now);
                        dispatch_actions(actions, &src, &dst, connector.as_ref(), &aprs_is_tx).await;
                    }
                }
            }

            _ = tick.tick() => {
                let now = unix_now();
                let cfg = engine.config();
                let src = cfg.call.clone();
                let dst = cfg.dst.clone();
                let actions = engine.tick_second(now);
                dispatch_actions(actions, &src, &dst, connector.as_ref(), &aprs_is_tx).await;
            }

            heard = overheard(&mut datagrams) => match heard {
                Ok(Datagram::Ui { pid: 0xF0, port, src, dst, via, payload, at }) => {
                    let path: Vec<String> = via.iter().map(ToString::to_string).collect();
                    let when = u64::try_from(at.as_second()).unwrap_or_default();
                    let actions = engine.process_rf_frame(
                        &src.to_string(), &dst.to_string(), &path, &payload, port.get(), when,
                    );
                    let cfg = engine.config();
                    let (own, to) = (cfg.call.clone(), cfg.dst.clone());
                    dispatch_actions(actions, &own, &to, connector.as_ref(), &aprs_is_tx).await;
                }
                Ok(Datagram::Ui { .. } | Datagram::Arngll { .. }) => {}
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    log::warn!("APRS fell behind the engine's datagrams, dropped {n}");
                }
                Err(broadcast::error::RecvError::Closed) => datagrams = None,
            }
        }
    }
}

/// Convert lat/lon to Maidenhead grid square (6-char).
fn lat_lon_to_grid(lat: f64, lon: f64) -> String {
    let lon = lon.clamp(-180.0, 180.0) + 180.0;
    let lat = lat.clamp(-90.0, 90.0) + 90.0;
    let mut grid = String::with_capacity(6);
    grid.push((b'A' + (lon / 20.0) as u8) as char);
    grid.push((b'A' + (lat / 10.0) as u8) as char);
    grid.push((b'0' + ((lon % 20.0) / 2.0) as u8) as char);
    grid.push((b'0' + (lat % 10.0) as u8) as char);
    let sub_lon = ((lon % 2.0) * 12.0).min(23.0) as u8;
    let sub_lat = ((lat % 1.0) * 24.0).min(23.0) as u8;
    grid.push((b'a' + sub_lon) as char);
    grid.push((b'a' + sub_lat) as char);
    grid
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aprs::config::Config;
    use tokio_util::sync::CancellationToken;

    fn test_config() -> Config {
        Config {
            call: "N0CALL-5".to_string(),
            beacon: Some(crate::aprs::config::AprsBeacon {
                interval: 60,
                ..crate::aprs::config::AprsBeacon::new(crate::aprs::config::Position {
                    lat: 42.0,
                    lon: -72.0,
                })
            }),
            ..Default::default()
        }
    }

    fn unattached() -> Arc<dyn Connector> {
        Arc::new(crate::core::transport::Unattached)
    }

    #[tokio::test]
    async fn a_datagram_heard_on_rf_reaches_the_station_database() {
        let engine = Engine::new(test_config());
        let cancel = CancellationToken::new();
        let (datagrams, rx) = broadcast::channel(4);
        let handle = spawn(engine, unattached(), None, rx, cancel.clone());

        datagrams
            .send(Datagram::Ui {
                port: port::Num::new(1).unwrap(),
                src: station::Id::parse("W1AW").unwrap(),
                dst: station::Id::parse("APRS").unwrap(),
                via: Vec::new(),
                pid: 0xF0,
                payload: Bytes::from_static(b"!4200.00N/07200.00W#"),
                at: jiff::Timestamp::from_second(1_800_000_000).unwrap(),
            })
            .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let overview = loop {
            let overview = handle.query_overview().await.unwrap();
            if !overview.is_empty() || tokio::time::Instant::now() > deadline {
                break overview;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(overview.len(), 1);
        assert_eq!(overview[0].call, "W1AW");
        assert_eq!(overview[0].last_port, 1);
        assert_eq!(overview[0].packet_count, 1);
        assert_eq!(overview[0].position, "42.0000, -72.0000");

        cancel.cancel();
    }

    #[tokio::test]
    async fn handle_query_overview_empty() {
        let engine = Engine::new(test_config());
        let cancel = CancellationToken::new();
        let handle = spawn(engine, unattached(), None, broadcast::channel(1).1, cancel.clone());

        let overview = handle.query_overview().await.unwrap();
        assert!(overview.is_empty());

        cancel.cancel();
    }

    #[tokio::test]
    async fn handle_query_command_data() {
        let engine = Engine::new(test_config());
        let cancel = CancellationToken::new();
        let handle = spawn(engine, unattached(), None, broadcast::channel(1).1, cancel.clone());

        let data = handle.query_command_data().await.unwrap();
        assert_eq!(data.station_count, 0);
        assert_eq!(data.messages_pending, 0);
        assert!(data.stations.is_empty());

        cancel.cancel();
    }

    #[tokio::test]
    async fn handle_query_station_detail_not_found() {
        let engine = Engine::new(test_config());
        let cancel = CancellationToken::new();
        let handle = spawn(engine, unattached(), None, broadcast::channel(1).1, cancel.clone());

        let detail = handle.query_station_detail("W1AW".to_string()).await.unwrap();
        assert!(detail.is_none());

        cancel.cancel();
    }

    #[tokio::test]
    async fn handle_query_data_export_empty() {
        let engine = Engine::new(test_config());
        let cancel = CancellationToken::new();
        let handle = spawn(engine, unattached(), None, broadcast::channel(1).1, cancel.clone());

        let data = handle.query_data_export().await.unwrap();
        assert!(data.is_empty());

        cancel.cancel();
    }

    #[test]
    fn grid_square_conversion() {
        let grid = lat_lon_to_grid(42.0, -72.0);
        assert_eq!(grid.len(), 6);
        // FN32 is the expected grid square for 42N 72W
        assert!(grid.starts_with("FN"));
    }

    #[test]
    fn format_elapsed_seconds() {
        assert_eq!(format_elapsed(100, 95), "5s ago");
    }

    #[test]
    fn format_elapsed_minutes() {
        assert_eq!(format_elapsed(1000, 700), "5m ago");
    }

    #[test]
    fn format_elapsed_hours() {
        assert_eq!(format_elapsed(10000, 1000), "2h 30m ago");
    }
}
