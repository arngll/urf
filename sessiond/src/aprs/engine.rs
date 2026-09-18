// SPDX-License-Identifier: MIT

//! APRS engine — ties together station DB, dupe filter, digi, messaging, and gating.

use std::collections::HashMap;

use crate::aprs::beacon;
use crate::aprs::config::Config;
#[cfg(test)]
use crate::aprs::config::{AprsBeacon, Position};
use crate::aprs::digi::{self, DigiHop, DigiResult};
use crate::aprs::dupe::DupeFilter;
use crate::aprs::gate;
use crate::aprs::message_handler::{MessageAction, MessageQueue};
use crate::aprs::parse;
use crate::aprs::station::StationDb;
use crate::aprs::types::Payload;
use crate::aprs::weather;

/// Time limit for position follow-up gating (40 minutes).
const GATE_TIME_LIMIT: u64 = 40 * 60;

/// Time window for gating position reports after a message was gated (15 minutes).
const POSITION_FOLLOWUP_SECS: u64 = 900;

/// Default interval for IGate status beacons (1 hour).
const STATUS_BEACON_INTERVAL: u32 = 3600;

/// Actions produced by the APRS engine for the I/O layer.
#[derive(Debug)]
pub enum Action {
    /// Send a frame on RF (specified port).
    TransmitRf { port: u16, info: Vec<u8> },
    /// Send a line to APRS-IS.
    SendToIs { line: String },
    /// A message was delivered (ACK received).
    MessageDelivered { msg_no: String },
    /// A message timed out.
    MessageTimedOut { msg_no: String },
}

/// An APRS object managed by this station.
///
/// Objects are beaconed periodically until killed. The format is:
/// `;NAME     *DDmm.hhN/DDDmm.hhWCcomment` (alive)
/// `;NAME     _DDmm.hhN/DDDmm.hhWCcomment` (killed)
#[derive(Debug, Clone)]
pub struct Object {
    /// Object name (up to 9 chars, space-padded).
    pub name: String,
    /// Latitude in decimal degrees.
    pub lat: f64,
    /// Longitude in decimal degrees.
    pub lon: f64,
    /// Symbol table character.
    pub symbol_table: u8,
    /// Symbol code character.
    pub symbol_code: u8,
    /// Whether the object is alive (true) or killed (false).
    pub alive: bool,
    /// Comment text appended after the position.
    pub comment: String,
    /// Beacon interval in seconds.
    pub interval: u32,
    /// Last transmission timestamp (unix seconds).
    pub last_tx: u64,
}

/// The main APRS engine.
pub struct Engine {
    config: Config,
    pub stations: StationDb,
    dupe: DupeFilter,
    pub messages: MessageQueue,
    beacon_timer: u32,
    age_timer: u32,
    enabled: bool,
    /// Tracks when we last gated a message for a source callsign.
    /// Used for position follow-up gating: if we gated a message from
    /// this source recently, subsequent position reports are also gated.
    last_msg_gated: HashMap<String, u64>,
    /// Active APRS objects managed by this station.
    objects: Vec<Object>,
    /// Counter for messages gated from IS to RF (for status beacon).
    pub msg_gate_count: u32,
    /// Counter for local stations heard on RF (for status beacon).
    pub loc_heard_count: u32,
    /// Timer for IGate status beacon (counts seconds).
    status_beacon_timer: u32,
    /// Last weather report (set externally for weather beaconing).
    pub last_wx_report: Option<crate::aprs::types::WeatherReport>,
}

impl Engine {
    /// Initialize the APRS engine from station config.
    ///
    /// Returns `None` if APRS is not configured (no APRS identity set).
    pub fn from_station_config(
        config: &crate::types::station::Config,
        offered: &std::collections::BTreeMap<crate::types::port::Num, crate::core::transport::Port>,
    ) -> Option<Self> {
        let a = config.aprs()?;
        let aprs_call = a.id.to_string();
        let ports: Vec<crate::types::port::Num> = if a.ports.is_empty() {
            offered.keys().copied().collect()
        } else {
            a.ports
                .iter()
                .filter_map(|name| {
                    crate::core::transport::named_port(offered, name, "services aprs ports")
                })
                .collect()
        };
        let aprs_config = Config {
            call: aprs_call.clone(),
            dst: a.dest.clone(),
            ports,
            rx_only: a.rx_only,
            beacon: a.beacon.clone(),
            gated_path: a.igate.as_ref().map(|igate| igate.path.clone()).unwrap_or_default(),
            digi: crate::aprs::digi::DigiConfig {
                my_id: aprs_call,
                standard_aliases: Vec::new(),
                trace_aliases: a.digipeat.trace.clone(),
                flood_aliases: a.digipeat.flood.clone(),
                ..Default::default()
            },
            max_stations: a.max_stations,
        };
        Some(Self::new(aprs_config))
    }

    pub fn new(config: Config) -> Self {
        let max_stations = config.max_stations;
        let enabled = !config.call.is_empty();
        Self {
            config,
            stations: StationDb::with_limits(max_stations, 12 * 3600),
            dupe: DupeFilter::new(),
            messages: MessageQueue::new(),
            beacon_timer: 0,
            age_timer: 0,
            enabled,
            last_msg_gated: HashMap::new(),
            objects: Vec::new(),
            msg_gate_count: 0,
            loc_heard_count: 0,
            status_beacon_timer: 0,
            last_wx_report: None,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Process a received RF frame (raw AX.25 info field, with source call and dst).
    ///
    /// Returns actions to dispatch (IS gating, digi retransmission, etc.).
    pub fn process_rf_frame(
        &mut self,
        source: &str,
        dst: &str,
        path: &[String],
        info: &[u8],
        port: u16,
        now: u64,
    ) -> Vec<Action> {
        let mut actions = Vec::new();

        if !self.hears(port) {
            return actions;
        }

        // Dupe check
        if self.dupe.is_duplicate(source, info, now) {
            return actions;
        }

        // Parse the payload
        let payload = match parse::parse_aprs_payload(dst.as_bytes(), info) {
            Ok(p) => p,
            Err(_) => return actions,
        };

        // Update station database
        self.stations.process_packet(source, &payload, port, now);
        self.loc_heard_count = self.loc_heard_count.saturating_add(1);

        // Handle queries addressed to us (A3)
        if let Payload::Query { ref query_type } = payload {
            let query_actions = self.handle_query(query_type);
            actions.extend(query_actions);
        }

        // Handle messages addressed to us
        if let Payload::Message(ref msg) = payload
            && msg.addressee.eq_ignore_ascii_case(&self.config.call)
        {
            let msg_actions =
                self.messages.process_incoming_message(source, &msg.text, msg.msg_no.as_deref());
            for ma in msg_actions {
                if let MessageAction::SendAck { addressee, msg_no } = ma {
                    let ack_info = format!(":{}:ack{}", pad_addressee(&addressee), msg_no);
                    actions.push(Action::TransmitRf { port, info: ack_info.into_bytes() });
                }
            }
        }

        // Handle ACK/REJ
        if let Payload::MessageAck { msg_no, .. } = &payload {
            let msg_actions = self.messages.process_ack(msg_no);
            for ma in msg_actions {
                if let MessageAction::Delivered { msg_no } = ma {
                    actions.push(Action::MessageDelivered { msg_no });
                }
            }
        } else if let Payload::MessageRej { msg_no, .. } = &payload {
            self.messages.process_rej(msg_no);
        }

        // Gate RF → IS
        let info_str = String::from_utf8_lossy(info);
        if let Some(is_line) = gate::gate_rf_to_is(source, dst, path, &info_str, &self.config.call)
        {
            actions.push(Action::SendToIs { line: is_line });
        }

        // Digipeating
        let digi_path: Vec<DigiHop> = path
            .iter()
            .map(|s| {
                let repeated = s.ends_with('*');
                let call = if repeated { &s[..s.len() - 1] } else { s };
                DigiHop::new(call, repeated)
            })
            .collect();

        if let DigiResult::Digipeat { path: new_path, ports } =
            digi::try_aprs_digi(&self.config.digi, &digi_path, port)
        {
            // Build info with modified path for digipeated frame
            for &tx_port in &ports {
                actions.push(Action::TransmitRf { port: tx_port, info: info.to_vec() });
            }
            let _ = new_path; // Path modification handled by caller
        }

        actions
    }

    /// Process a received APRS-IS packet (TNC2 format line).
    ///
    /// Implements IS-to-RF gating per the APRS IGate specification:
    /// 1. Gate message packets to RF if the addressee was heard on RF (within
    ///    the time limit), the sender was NOT heard on RF, and there is no
    ///    TCPXX/NOGATE/RFONLY in the path.
    /// 2. After gating a message, record the source so position follow-up
    ///    reports from the same source are also gated for 15 minutes.
    /// 3. Gate position reports from stations that recently had messages gated.
    pub fn process_is_packet(&mut self, line: &str, now: u64) -> Vec<Action> {
        let mut actions = Vec::new();

        // Parse TNC2 line: SOURCE>DEST,path:info
        let (source, dst, path, info) = match parse_tnc2_line(line) {
            Some(parts) => parts,
            None => return actions,
        };

        // Parse and update station DB
        if let Ok(payload) = parse::parse_aprs_payload(dst.as_bytes(), info.as_bytes()) {
            self.stations.process_packet(&source, &payload, 0, now);
        }

        // Gate IS → RF
        if self.config.rx_only {
            return actions;
        }

        // Check path for TCPXX/NOGATE/RFONLY
        let path_str = path.join(",").to_uppercase();
        if path_str.contains("TCPXX") || path_str.contains("NOGATE") || path_str.contains("RFONLY")
        {
            return actions;
        }

        // Don't gate third-party traffic
        if info.starts_with('}') {
            return actions;
        }

        // Dupe check
        if self.dupe.is_duplicate(&source, info.as_bytes(), now) {
            return actions;
        }

        let my_id = &self.config.call;

        let mut should_gate = false;
        let mut gate_port: Option<u16> = None;

        // 1. Message gating
        if info.starts_with(':')
            && let Some(msg_part) = info.strip_prefix(':')
            && let Some(colon_pos) = msg_part.find(':')
        {
            let addressee = msg_part[..colon_pos].trim();

            // Don't gate messages addressed to us
            if addressee.eq_ignore_ascii_case(my_id) {
                return actions;
            }

            // Check sender not recently heard on RF
            let sender_on_rf = self.stations.iter().any(|s| {
                s.call.eq_ignore_ascii_case(&source)
                    && s.last_port > 0
                    && now.saturating_sub(s.last_heard) < GATE_TIME_LIMIT
            });
            if sender_on_rf {
                return actions;
            }

            // Check addressee heard on RF
            let addr_station = self.stations.iter().find(|s| {
                s.call.eq_ignore_ascii_case(addressee)
                    && s.last_port > 0
                    && now.saturating_sub(s.last_heard) < GATE_TIME_LIMIT
            });

            if let Some(stn) = addr_station {
                should_gate = true;
                gate_port = Some(stn.last_port);
                self.msg_gate_count = self.msg_gate_count.saturating_add(1);
                // Record that we gated a message for this source
                self.last_msg_gated.insert(source.to_uppercase(), now);
            }
        }

        // 2. Position follow-up gating: if this station recently had a message
        // gated, also gate its position reports so the addressee can see them.
        if !should_gate && is_position_report(&info) {
            let source_upper = source.to_uppercase();
            if let Some(&last_msg_time) = self.last_msg_gated.get(&source_upper)
                && now.saturating_sub(last_msg_time) < POSITION_FOLLOWUP_SECS
            {
                // Find the source station's RF port for directed gating
                let stn = self
                    .stations
                    .iter()
                    .find(|s| s.call.eq_ignore_ascii_case(&source) && s.last_port > 0);
                if let Some(s) = stn {
                    gate_port = Some(s.last_port);
                }
                should_gate = true;
            }
        }

        // Transmit if we decided to gate
        if should_gate {
            let wrapped = format!("}}{source}>{dst},TCPIP,{my_id}*:{info}",);

            if let Some(port) = gate_port {
                // Gate to the specific port where the addressee/station was heard
                actions.push(Action::TransmitRf { port, info: wrapped.into_bytes() });
            } else {
                // Fallback: transmit on all APRS ports
                self.transmit_on_all_ports(&mut actions, wrapped.into_bytes());
            }
        }

        actions
    }

    // === A1: Object TX lifecycle ===

    /// Add or update an APRS object for periodic beaconing.
    ///
    /// If an object with the same name already exists, it is updated in place.
    /// Otherwise a new object is appended with `last_tx = 0` to force immediate
    /// transmission.
    pub fn add_object(&mut self, mut obj: Object) {
        if let Some(existing) = self.objects.iter_mut().find(|o| o.name == obj.name) {
            existing.lat = obj.lat;
            existing.lon = obj.lon;
            existing.symbol_table = obj.symbol_table;
            existing.symbol_code = obj.symbol_code;
            existing.comment = obj.comment.clone();
            existing.interval = obj.interval;
            existing.alive = true;
            existing.last_tx = 0;
        } else {
            obj.last_tx = 0;
            obj.alive = true;
            self.objects.push(obj);
        }
    }

    /// Kill an existing APRS object. It will be transmitted once as killed
    /// and then removed on the next aging cycle.
    pub fn kill_object(&mut self, name: &str) {
        if let Some(obj) = self.objects.iter_mut().find(|o| o.name == name) {
            obj.alive = false;
            obj.last_tx = 0; // Force immediate transmission of the kill.
        }
    }

    /// Format an APRS object packet info field.
    ///
    /// Format: `;NAME     *DDmm.hhN/DDDmm.hhWCcomment` (alive)
    ///         `;NAME     _DDmm.hhN/DDDmm.hhWCcomment` (killed)
    pub fn format_object_packet(obj: &Object) -> String {
        let state_char = if obj.alive { '*' } else { '_' };
        let lat = obj.lat;
        let lon = obj.lon;

        let ns = if lat >= 0.0 { 'N' } else { 'S' };
        let ew = if lon >= 0.0 { 'E' } else { 'W' };

        let lat_abs = lat.abs();
        let lon_abs = lon.abs();

        let lat_deg = lat_abs as u16;
        let lat_min = (lat_abs - lat_deg as f64) * 60.0;
        let lon_deg = lon_abs as u16;
        let lon_min = (lon_abs - lon_deg as f64) * 60.0;

        format!(
            ";{:<9}{}{:02}{:05.2}{}{}{:03}{:05.2}{}{}{}",
            obj.name,
            state_char,
            lat_deg,
            lat_min,
            ns,
            obj.symbol_table as char,
            lon_deg,
            lon_min,
            ew,
            obj.symbol_code as char,
            obj.comment,
        )
    }

    /// Return a reference to the active objects.
    pub fn objects(&self) -> &[Object] {
        &self.objects
    }

    // === A3: Query response handling ===

    /// Handle an APRS query and produce response actions.
    ///
    /// Supported queries:
    /// - `?APRS?` — respond with position beacon.
    /// - `?WX?` — respond with weather report (if available).
    /// - `?IGATE?` — respond with IGate status.
    pub fn handle_query(&self, query_type: &str) -> Vec<Action> {
        let mut actions = Vec::new();

        if self.config.rx_only {
            return actions;
        }

        if query_type.starts_with("APRS?") {
            if let Some(beacon) = &self.config.beacon {
                let info = beacon::format_position_beacon(beacon);
                self.transmit_on_all_ports(&mut actions, info.into_bytes());
            }
        } else if query_type.starts_with("WX?") {
            if let (Some(beacon), Some(report)) = (&self.config.beacon, &self.last_wx_report) {
                let info = weather::format_wx_position(
                    beacon.position.lat,
                    beacon.position.lon,
                    b'/',
                    report,
                );
                self.transmit_on_all_ports(&mut actions, info.into_bytes());
            }
        } else if query_type.starts_with("IGATE?") {
            let info =
                format!("<IGATE,MSG_CNT={},LOC_CNT={}", self.msg_gate_count, self.loc_heard_count,);
            self.transmit_on_all_ports(&mut actions, info.into_bytes());
        }

        actions
    }

    fn hears(&self, port: u16) -> bool {
        self.config.ports.is_empty() || self.config.ports.iter().any(|p| u16::from(*p) == port)
    }

    /// Transmit data on all configured APRS ports (shared helper).
    fn transmit_on_all_ports(&self, actions: &mut Vec<Action>, info: Vec<u8>) {
        if self.config.ports.is_empty() {
            actions.push(Action::TransmitRf { port: 1, info });
            return;
        }
        for port in &self.config.ports {
            actions.push(Action::TransmitRf { port: u16::from(*port), info: info.clone() });
        }
    }

    /// Per-second timer tick. Handles beacon, message retries, object TX,
    /// status beacons, and station aging.
    pub fn tick_second(&mut self, now: u64) -> Vec<Action> {
        let mut actions = Vec::new();

        // Message queue retries
        let msg_actions = self.messages.tick(now);
        for ma in msg_actions {
            match ma {
                MessageAction::SendMessage { addressee, text, msg_no } => {
                    let info = format!(":{}{}{{{}", pad_addressee(&addressee), text, msg_no,);
                    self.transmit_on_all_ports(&mut actions, info.into_bytes());
                }
                MessageAction::Delivered { msg_no } => {
                    actions.push(Action::MessageDelivered { msg_no });
                }
                MessageAction::TimedOut { msg_no } => {
                    actions.push(Action::MessageTimedOut { msg_no });
                }
                MessageAction::SendAck { .. } | MessageAction::Rejected { .. } => {}
            }
        }

        // Beacon timer
        if let Some(beacon) = &self.config.beacon
            && beacon.interval > 0
            && !self.config.rx_only
        {
            self.beacon_timer += 1;
            if self.beacon_timer >= beacon.interval {
                self.beacon_timer = 0;
                let info = beacon::format_position_beacon(beacon);
                let is_line = beacon::format_tnc2_line(
                    &self.config.call,
                    &self.config.dst,
                    &beacon.path,
                    &info,
                );
                actions.push(Action::SendToIs { line: is_line });
                self.transmit_on_all_ports(&mut actions, info.into_bytes());
            }
        }

        // Object beaconing (A1)
        for obj in &mut self.objects {
            if obj.interval > 0 && now.saturating_sub(obj.last_tx) >= obj.interval as u64 {
                obj.last_tx = now;
            }
        }
        // Collect packets for objects that need transmitting (separate loop to avoid borrow issues).
        let obj_packets: Vec<String> = self
            .objects
            .iter()
            .filter(|o| o.last_tx == now)
            .map(Self::format_object_packet)
            .collect();
        for pkt in obj_packets {
            self.transmit_on_all_ports(&mut actions, pkt.into_bytes());
        }
        // Remove killed objects that have been transmitted.
        self.objects.retain(|o| o.alive || o.last_tx == 0);

        // IGate status beacon (A7) — emitted hourly.
        if !self.config.rx_only {
            self.status_beacon_timer += 1;
            if self.status_beacon_timer >= STATUS_BEACON_INTERVAL {
                self.status_beacon_timer = 0;
                let info = format!(
                    "<IGATE,MSG_CNT={},LOC_CNT={}",
                    self.msg_gate_count, self.loc_heard_count,
                );
                let path = self.config.beacon.as_ref().map(|b| b.path.as_slice()).unwrap_or(&[]);
                let is_line =
                    beacon::format_tnc2_line(&self.config.call, &self.config.dst, path, &info);
                actions.push(Action::SendToIs { line: is_line });
            }
        }

        // Station aging (every 60 seconds)
        self.age_timer += 1;
        if self.age_timer >= 60 {
            self.age_timer = 0;
            self.stations.age_stations(now);
            self.dupe.expire(now);
            // Clean up old message gating records
            self.last_msg_gated
                .retain(|_, &mut ts| now.saturating_sub(ts) < POSITION_FOLLOWUP_SECS * 2);
        }

        actions
    }

    /// Get station count.
    pub fn station_count(&self) -> usize {
        self.stations.count()
    }
}

/// Check whether an APRS info field is a position report.
///
/// Position reports start with `!`, `/`, `=`, or `@` per the APRS spec.
fn is_position_report(info: &str) -> bool {
    matches!(info.as_bytes().first(), Some(b'!') | Some(b'/') | Some(b'=') | Some(b'@'))
}

/// Pad an APRS addressee to 9 characters.
fn pad_addressee(call: &str) -> String {
    format!("{call:<9}")
}

/// Parse a TNC2-format line into (source, dst, path, info).
fn parse_tnc2_line(line: &str) -> Option<(String, String, Vec<String>, String)> {
    let line = line.trim();

    // Skip server comments
    if line.starts_with('#') {
        return None;
    }

    let colon_pos = line.find(':')?;
    let header = &line[..colon_pos];
    let info = &line[colon_pos + 1..];

    let gt_pos = header.find('>')?;
    let source = header[..gt_pos].to_string();
    let rest = &header[gt_pos + 1..];

    let parts: Vec<&str> = rest.split(',').collect();
    let dst = parts.first()?.to_string();
    let path: Vec<String> = parts.iter().skip(1).map(|s| s.to_string()).collect();

    Some((source, dst, path, info.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> Config {
        Config {
            call: "N0CALL-5".to_string(),
            beacon: Some(AprsBeacon {
                interval: 60,
                ..AprsBeacon::new(Position { lat: 42.0, lon: -72.0 })
            }),
            ..Default::default()
        }
    }

    #[test]
    fn test_parse_tnc2_line() {
        let (src, dst, path, info) =
            parse_tnc2_line("W1AW>APRS,WIDE1-1:!4200.00N/07200.00W#").unwrap();
        assert_eq!(src, "W1AW");
        assert_eq!(dst, "APRS");
        assert_eq!(path, vec!["WIDE1-1"]);
        assert_eq!(info, "!4200.00N/07200.00W#");
    }

    #[test]
    fn test_parse_tnc2_no_path() {
        let (src, dst, path, _) = parse_tnc2_line("W1AW>APRS:>status").unwrap();
        assert_eq!(src, "W1AW");
        assert_eq!(dst, "APRS");
        assert!(path.is_empty());
    }

    #[test]
    fn test_parse_tnc2_comment() {
        assert!(parse_tnc2_line("# comment line").is_none());
    }

    #[test]
    fn test_pad_addressee() {
        assert_eq!(pad_addressee("W1AW"), "W1AW     ");
        assert_eq!(pad_addressee("W1AW-5"), "W1AW-5   ");
    }

    #[test]
    fn test_engine_process_rf() {
        let config = test_config();
        let mut engine = Engine::new(config);
        let info = b"!4200.00N/07200.00W#Test";
        let actions = engine.process_rf_frame("W1AW", "APRS", &[], info, 1, 1000);
        // Should at least try to gate to IS
        assert!(actions.iter().any(|a| matches!(a, Action::SendToIs { .. })));
        assert_eq!(engine.station_count(), 1);
    }

    #[test]
    fn test_engine_dupe_suppression() {
        let config = test_config();
        let mut engine = Engine::new(config);
        let info = b"!4200.00N/07200.00W#Test";
        engine.process_rf_frame("W1AW", "APRS", &[], info, 1, 1000);
        let actions = engine.process_rf_frame("W1AW", "APRS", &[], info, 1, 1001);
        // Duplicate should produce no actions
        assert!(actions.is_empty());
    }

    #[test]
    fn test_engine_tick_beacon() {
        let config = Config {
            call: "N0CALL".to_string(),
            beacon: Some(AprsBeacon {
                interval: 2,
                ..AprsBeacon::new(Position { lat: 42.0, lon: -72.0 })
            }),
            ..Default::default()
        };
        let mut engine = Engine::new(config);
        // First second: no beacon
        let actions = engine.tick_second(100);
        assert!(!actions.iter().any(|a| matches!(a, Action::SendToIs { .. })));
        // Second second: beacon fires
        let actions = engine.tick_second(101);
        assert!(actions.iter().any(|a| matches!(a, Action::SendToIs { .. })));
    }

    #[test]
    fn test_engine_is_packet() {
        let config = test_config();
        let mut engine = Engine::new(config);
        let actions = engine.process_is_packet("W2XX>APRS,TCPIP*:!4200.00N/07200.00W#", 1000);
        // Position packet from IS should not be gated to RF
        assert!(actions.is_empty());
        assert_eq!(engine.station_count(), 1);
    }

    #[test]
    fn test_engine_disabled() {
        let config = Config::default(); // empty call = disabled
        let engine = Engine::new(config);
        assert!(!engine.enabled());
    }

    #[test]
    fn test_is_position_report() {
        assert!(is_position_report("!4200.00N/07200.00W#"));
        assert!(is_position_report("/092345z4903.50N/07201.75W>"));
        assert!(is_position_report("=4903.50N/07201.75W-"));
        assert!(is_position_report("@092345z4903.50N/07201.75W_"));
        assert!(!is_position_report(":W1AW     :Hello{123"));
        assert!(!is_position_report(">status"));
        assert!(!is_position_report(""));
    }

    #[test]
    fn test_is_to_rf_message_gating() {
        let config = test_config();
        let mut engine = Engine::new(config);

        // First, hear W1AW on RF so it's in the station DB with a port > 0
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", 1, 1000);
        assert_eq!(engine.station_count(), 1);

        // Now receive a message from IS addressed to W1AW
        let actions = engine.process_is_packet("W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);

        // Should gate this message to RF
        assert!(
            actions.iter().any(|a| matches!(a, Action::TransmitRf { .. })),
            "Expected message to be gated to RF, but got: {:?}",
            actions,
        );

        // Check the gated frame is in third-party format
        for action in &actions {
            if let Action::TransmitRf { info, .. } = action {
                let s = String::from_utf8_lossy(info);
                assert!(s.starts_with('}'), "Expected third-party wrapper, got: {}", s);
                assert!(s.contains("TCPIP"), "Expected TCPIP in gated frame: {}", s);
            }
        }
    }

    #[test]
    fn test_is_to_rf_position_followup() {
        let config = test_config();
        let mut engine = Engine::new(config);

        // Hear W1AW on RF
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", 1, 1000);

        // Gate a message from W2XX (creates last_msg_gated entry)
        let actions = engine.process_is_packet("W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);
        assert!(actions.iter().any(|a| matches!(a, Action::TransmitRf { .. })));

        // Now a position report from W2XX should also be gated (within 15 min)
        let actions = engine.process_is_packet("W2XX>APRS,TCPIP*:!4200.00N/07200.00W#", 1100);
        assert!(
            actions.iter().any(|a| matches!(a, Action::TransmitRf { .. })),
            "Expected position follow-up to be gated, but got: {:?}",
            actions,
        );
    }

    #[test]
    fn test_is_to_rf_position_followup_expired() {
        let config = test_config();
        let mut engine = Engine::new(config);

        // Hear W1AW on RF
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", 1, 1000);

        // Gate a message from W2XX
        engine.process_is_packet("W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);

        // After 15+ minutes, position reports should NOT be gated
        let actions = engine.process_is_packet(
            "W2XX>APRS,TCPIP*:!4200.00N/07200.00W#",
            1001 + POSITION_FOLLOWUP_SECS + 1,
        );
        assert!(
            actions.is_empty(),
            "Expected expired position follow-up NOT to be gated, but got: {:?}",
            actions,
        );
    }

    #[test]
    fn test_is_to_rf_nogate_path() {
        let config = test_config();
        let mut engine = Engine::new(config);

        // Hear W1AW on RF
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", 1, 1000);

        // Message with NOGATE in path should not be gated
        let actions =
            engine.process_is_packet("W2XX>APRS,TCPIP*,NOGATE::W1AW     :Hello{123", 1001);
        assert!(actions.is_empty());
    }

    #[test]
    fn test_is_to_rf_sender_heard_on_rf() {
        let config = test_config();
        let mut engine = Engine::new(config);

        // Hear both W1AW and W2XX on RF
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", 1, 1000);
        engine.process_rf_frame("W2XX", "APRS", &[], b"!4200.00N/07200.00W#", 1, 1000);

        // Message from W2XX (heard on RF) to W1AW should NOT be gated
        // because the sender was already heard on RF
        let actions = engine.process_is_packet("W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);
        assert!(
            actions.is_empty(),
            "Expected message from RF-heard sender NOT to be gated, but got: {:?}",
            actions,
        );
    }

    // === A1: Object TX tests ===

    #[test]
    fn test_format_object_packet_alive() {
        let obj = Object {
            name: "TestObj".to_string(),
            lat: 49.05833,
            lon: -72.02917,
            symbol_table: b'/',
            symbol_code: b'-',
            alive: true,
            comment: "Test comment".to_string(),
            interval: 600,
            last_tx: 0,
        };
        let pkt = Engine::format_object_packet(&obj);
        assert!(pkt.starts_with(";TestObj  *"));
        assert!(pkt.contains("N/"));
        assert!(pkt.contains("W-"));
        assert!(pkt.ends_with("Test comment"));
    }

    #[test]
    fn test_format_object_packet_killed() {
        let obj = Object {
            name: "TestObj".to_string(),
            lat: 42.0,
            lon: -72.0,
            symbol_table: b'/',
            symbol_code: b'-',
            alive: false,
            comment: "Gone".to_string(),
            interval: 600,
            last_tx: 0,
        };
        let pkt = Engine::format_object_packet(&obj);
        assert!(pkt.contains("_"));
        assert!(pkt.starts_with(";TestObj  _"));
    }

    fn make_object(name: &str, interval: u32) -> Object {
        Object {
            name: name.to_string(),
            lat: 42.0,
            lon: -72.0,
            symbol_table: b'/',
            symbol_code: b'-',
            alive: true,
            comment: "Test".to_string(),
            interval,
            last_tx: 0,
        }
    }

    #[test]
    fn test_add_and_kill_object() {
        let config = test_config();
        let mut engine = Engine::new(config);
        engine.add_object(make_object("MyObj", 300));
        assert_eq!(engine.objects().len(), 1);
        assert!(engine.objects()[0].alive);

        engine.kill_object("MyObj");
        assert!(!engine.objects()[0].alive);
    }

    #[test]
    fn test_object_beaconing_in_tick() {
        let config = test_config();
        let mut engine = Engine::new(config);
        engine.add_object(make_object("Beacon", 10));

        // First tick at t=100: object has last_tx=0, interval=10, so 100-0 >= 10
        let actions = engine.tick_second(100);
        assert!(
            actions.iter().any(|a| matches!(a, Action::TransmitRf { .. })),
            "Expected object to be transmitted, got: {:?}",
            actions,
        );
    }

    // === A3: Query response tests ===

    #[test]
    fn test_handle_query_aprs() {
        let config = test_config();
        let engine = Engine::new(config);
        let actions = engine.handle_query("APRS?");
        assert!(
            actions.iter().any(|a| matches!(a, Action::TransmitRf { .. })),
            "Expected position beacon response",
        );
    }

    #[test]
    fn test_handle_query_igate() {
        let config = test_config();
        let engine = Engine::new(config);
        let actions = engine.handle_query("IGATE?");
        assert!(!actions.is_empty());
        if let Action::TransmitRf { info, .. } = &actions[0] {
            let s = String::from_utf8_lossy(info);
            assert!(s.contains("IGATE"), "Expected IGATE status, got: {}", s);
            assert!(s.contains("MSG_CNT=0"));
        }
    }

    #[test]
    fn test_handle_query_wx_no_report() {
        let config = test_config();
        let engine = Engine::new(config);
        let actions = engine.handle_query("WX?");
        // No weather report set, should produce no actions
        assert!(actions.is_empty());
    }

    #[test]
    fn test_handle_query_rx_only() {
        let config = Config { call: "N0CALL".to_string(), rx_only: true, ..Default::default() };
        let engine = Engine::new(config);
        let actions = engine.handle_query("APRS?");
        assert!(actions.is_empty(), "RX-only engine should not respond to queries");
    }

    #[test]
    fn test_rf_query_triggers_response() {
        let config = test_config();
        let mut engine = Engine::new(config);
        let actions = engine.process_rf_frame("W1AW", "APRS", &[], b"?APRS?", 1, 1000);
        // Should produce a position response + IS gate
        assert!(
            actions.iter().any(|a| matches!(a, Action::TransmitRf { .. })),
            "Expected query response, got: {:?}",
            actions,
        );
    }

    // === A7: Status beacon tests ===

    #[test]
    fn test_status_beacon_hourly() {
        let config = Config { call: "N0CALL".to_string(), ..Default::default() };
        let mut engine = Engine::new(config);
        // Tick for STATUS_BEACON_INTERVAL seconds
        let mut found_status = false;
        for i in 0..STATUS_BEACON_INTERVAL + 1 {
            let actions = engine.tick_second(1000 + i as u64);
            for action in &actions {
                if let Action::SendToIs { line } = action
                    && line.contains("IGATE")
                {
                    found_status = true;
                }
            }
        }
        assert!(found_status, "Expected status beacon after 1 hour");
    }

    #[test]
    fn test_loc_heard_count_increments() {
        let config = test_config();
        let mut engine = Engine::new(config);
        assert_eq!(engine.loc_heard_count, 0);
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", 1, 1000);
        assert_eq!(engine.loc_heard_count, 1);
    }

    #[test]
    fn the_ports_aprs_is_configured_for_are_named() {
        let offered = |names: &[&str]| -> std::collections::BTreeMap<
            crate::types::port::Num,
            crate::core::transport::Port,
        > {
            names
                .iter()
                .enumerate()
                .map(|(at, name)| {
                    let num = crate::types::port::Num::new(u16::try_from(at + 1).unwrap()).unwrap();
                    (
                        num,
                        crate::core::transport::Port {
                            num,
                            name: (*name).to_owned(),
                            station: None,
                            modem: "tw".to_owned(),
                            channel: (*name).to_owned(),
                        },
                    )
                })
                .collect()
        };
        let station = |ports: &str| {
            crate::config::parse_kdl_station_config(&format!(
                "station {{ callsign \"N7LEM\" }}\nservices {{ aprs {{ id \"N7LEM-9\"{ports} }} }}"
            ))
            .unwrap()
            .into_config()
        };
        let ports = |engine: &Engine| engine.config().ports.clone();

        let engine =
            Engine::from_station_config(&station("; ports \"vhf1\""), &offered(&["vhf0", "vhf1"]))
                .unwrap();
        assert_eq!(ports(&engine), vec![crate::types::port::Num::new(2).unwrap()]);

        let engine =
            Engine::from_station_config(&station(""), &offered(&["vhf0", "vhf1"])).unwrap();
        assert_eq!(
            ports(&engine),
            vec![
                crate::types::port::Num::new(1).unwrap(),
                crate::types::port::Num::new(2).unwrap(),
            ],
            "naming no port is every port the engine offers"
        );

        let engine =
            Engine::from_station_config(&station("; ports \"70cm\""), &offered(&["vhf0"])).unwrap();
        assert!(ports(&engine).is_empty(), "a port this engine does not offer is not one of them");
    }

    #[test]
    fn test_msg_gate_count_increments() {
        let config = test_config();
        let mut engine = Engine::new(config);
        assert_eq!(engine.msg_gate_count, 0);
        // Hear W1AW on RF so it's in station DB
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", 1, 1000);
        // Gate a message from IS addressed to W1AW
        engine.process_is_packet("W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);
        assert_eq!(engine.msg_gate_count, 1);
    }
}
