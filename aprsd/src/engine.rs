// SPDX-License-Identifier: ISC

//! APRS engine — ties together station DB, dupe filter, digi, messaging, and gating.

use std::collections::HashMap;

use crate::beacon;
#[cfg(test)]
use crate::config::AprsBeacon;
use crate::config::AprsObject;
use crate::config::Config;
use crate::digi::{self, DigiHop, DigiResult};
use crate::dupe::DupeFilter;
use crate::gate;
use crate::message_handler::{MessageAction, MessageQueue};
use crate::parse;
use crate::station::StationDb;
use crate::types::{CourseSpeed, ObjState, Payload, Position};
use crate::weather;

/// Time limit for position follow-up gating (40 minutes).
const GATE_TIME_LIMIT: u64 = 40 * 60;

/// Time window for gating position reports after a message was gated (15 minutes).
const POSITION_FOLLOWUP_SECS: u64 = 900;

/// Default interval for IGate status beacons (1 hour).
const STATUS_BEACON_INTERVAL: u64 = 3600;

/// How often the station table is aged and the dupe filter expired.
const STATION_AGING_INTERVAL: u64 = 60;

/// Whether `every` seconds have passed since the deadline in `next`
/// was set; a deadline not yet set is set from `now`.
fn due(next: &mut Option<u64>, now: u64, every: u64) -> bool {
    match *next {
        Some(at) if now >= at => {
            *next = Some(now + every);
            true
        }
        Some(_) => false,
        None => {
            *next = Some(now + every);
            false
        }
    }
}

/// Actions produced by the APRS engine for the I/O layer.
#[derive(Debug)]
pub enum Action {
    /// Send a frame on RF (specified port).
    TransmitRf {
        port: String,
        info: Vec<u8>,
    },
    /// Send a line to APRS-IS.
    SendToIs {
        line: String,
    },
    /// A message was delivered (ACK received).
    MessageDelivered {
        msg_no: String,
    },
    /// A message timed out.
    MessageTimedOut {
        msg_no: String,
    },
    AskWeather(WeatherFor),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherFor {
    Beacon,
    Query,
}

/// The main APRS engine.
pub struct Engine {
    config: Config,
    pub stations: StationDb,
    dupe: DupeFilter,
    pub messages: MessageQueue,
    next_beacon: Option<u64>,
    next_aging: Option<u64>,
    enabled: bool,
    /// Tracks when we last gated a message for a source callsign,
    /// and on which port.  Used for position follow-up gating: if we
    /// gated a message from this source recently, subsequent position
    /// reports are also gated, to the same port.
    last_msg_gated: HashMap<String, (u64, String)>,
    /// Active APRS objects managed by this station.
    objects: Vec<Beaconed>,
    /// Counter for messages gated from IS to RF (for status beacon).
    pub msg_gate_count: u32,
    /// Counter for local stations heard on RF (for status beacon).
    pub loc_heard_count: u32,
    /// When the IGate status beacon is next due.
    next_status: Option<u64>,
    next_weather: Option<u64>,
    position: Option<Position>,
    motion: Option<CourseSpeed>,
    beaconed: Option<(u64, f64)>,
}

impl Engine {
    /// The engine as the `aprs` stanza configures it, hearing and
    /// sending on the ports it names, or on every port the engine
    /// offers when it names none.
    pub fn for_service(a: &crate::config::AprsConfig, offered: &[String]) -> Self {
        let ports = if a.ports.is_empty() { offered.to_vec() } else { a.ports.clone() };
        let aprs_config = Config {
            id: a.id.clone(),
            dst: a.dest.clone(),
            ports,
            rx_only: a.rx_only,
            beacon: a.beacon.clone(),
            gated_path: a.igate.as_ref().map(|igate| igate.path.clone()).unwrap_or_default(),
            digi: crate::digi::DigiConfig {
                my_id: a.id.clone(),
                standard_aliases: a.digipeat.alias.clone(),
                trace_aliases: a.digipeat.trace.clone(),
                flood_aliases: a.digipeat.flood.clone(),
                cross_port_map: a
                    .digipeat
                    .cross
                    .iter()
                    .map(|c| (c.from.clone(), c.to.clone()))
                    .collect(),
            },
            max_stations: a.max_stations,
            objects: a.objects.clone(),
            position: a.position,
            weather: a.weather.as_ref().map(|weather| weather.interval),
            smart: a.gps.as_ref().map(|gps| gps.smart.clone()),
        };
        Self::new(aprs_config)
    }

    pub fn new(config: Config) -> Self {
        let max_stations = config.max_stations;
        let enabled = !config.id.is_empty();
        let position = config.position;
        let objects = config
            .objects
            .iter()
            .map(|object| Beaconed { object: object.clone(), next: 0 })
            .collect();
        Self {
            config,
            stations: StationDb::with_limits(max_stations, crate::station::STATION_AGE_SECS),
            dupe: DupeFilter::new(),
            messages: MessageQueue::new(),
            next_beacon: None,
            next_aging: None,
            enabled,
            last_msg_gated: HashMap::new(),
            objects,
            msg_gate_count: 0,
            loc_heard_count: 0,
            next_status: None,
            next_weather: None,
            position,
            motion: None,
            beaconed: None,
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
        port: &str,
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
            && msg.addressee.eq_ignore_ascii_case(&self.config.id)
        {
            let msg_actions =
                self.messages.process_incoming_message(source, &msg.text, msg.msg_no.as_deref());
            for ma in msg_actions {
                if let MessageAction::SendAck { addressee, msg_no } = ma {
                    let ack_info = format!(":{}:ack{}", pad_addressee(&addressee), msg_no);
                    actions.push(Action::TransmitRf {
                        port: port.to_owned(),
                        info: ack_info.into_bytes(),
                    });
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
        if let Some(is_line) = gate::gate_rf_to_is(source, dst, path, &info_str, &self.config.id) {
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
            for tx_port in &ports {
                actions.push(Action::TransmitRf { port: tx_port.clone(), info: info.to_vec() });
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
            self.stations.process_packet(&source, &payload, "", now);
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

        let my_id = &self.config.id;

        let mut gate_port: Option<String> = None;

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
                s.id.eq_ignore_ascii_case(&source)
                    && !s.last_port.is_empty()
                    && now.saturating_sub(s.last_heard) < GATE_TIME_LIMIT
            });
            if sender_on_rf {
                return actions;
            }

            // Check addressee heard on RF
            let addr_station = self.stations.iter().find(|s| {
                s.id.eq_ignore_ascii_case(addressee)
                    && !s.last_port.is_empty()
                    && now.saturating_sub(s.last_heard) < GATE_TIME_LIMIT
            });

            if let Some(stn) = addr_station {
                gate_port = Some(stn.last_port.clone());
                self.msg_gate_count = self.msg_gate_count.saturating_add(1);
                // Record that we gated a message for this source
                self.last_msg_gated.insert(source.to_uppercase(), (now, stn.last_port.clone()));
            }
        }

        // 2. Position follow-up gating: if this station recently had a message
        // gated, also gate its position reports so the addressee can see them.
        if gate_port.is_none() && is_position_report(&info) {
            let source_upper = source.to_uppercase();
            if let Some((last_msg_time, port)) = self.last_msg_gated.get(&source_upper)
                && now.saturating_sub(*last_msg_time) < POSITION_FOLLOWUP_SECS
            {
                gate_port = Some(port.clone());
            }
        }

        // Transmit if we decided to gate
        if let Some(port) = gate_port {
            let wrapped = format!("}}{source}>{dst},TCPIP,{my_id}*:{info}",);
            // Gate to the specific port where the addressee/station was heard
            actions.push(Action::TransmitRf { port, info: wrapped.into_bytes() });
        }

        actions
    }

    /// Kill an existing APRS object. It is transmitted once as killed
    /// and removed.
    pub fn kill_object(&mut self, name: &str, now: u64) -> Option<Vec<Action>> {
        let at = self.objects.iter().position(|b| b.object.name.as_str() == name)?;
        let Beaconed { object, .. } = self.objects.remove(at);
        let mut actions = Vec::new();
        if !self.config.rx_only {
            self.announce(&mut actions, object_report(&object, ObjState::Killed, now));
        }
        Some(actions)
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
            if let (Some(beacon), Some(position)) = (&self.config.beacon, &self.position) {
                let info = beacon::format_position_beacon(beacon, position, self.motion.as_ref());
                self.transmit_on_all_ports(&mut actions, info.into_bytes());
            }
        } else if query_type.starts_with("WX?") {
            if self.config.weather.is_some() {
                actions.push(Action::AskWeather(WeatherFor::Query));
            }
        } else if query_type.starts_with("IGATE?") {
            let info =
                format!("<IGATE,MSG_CNT={},LOC_CNT={}", self.msg_gate_count, self.loc_heard_count,);
            self.transmit_on_all_ports(&mut actions, info.into_bytes());
        }

        actions
    }

    pub fn fix(&mut self, fix: crate::gps::Fix) {
        if self.config.smart.is_none() {
            return;
        }
        self.position = Some(fix.position);
        if fix.motion.is_some() {
            self.motion = fix.motion;
        }
    }

    pub fn weather(
        &self,
        report: &crate::types::WeatherReport,
        wanted: WeatherFor,
        now: u64,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        if self.config.rx_only {
            return actions;
        }
        let info = match &self.position {
            Some(position) => weather::format_wx_position(position, b'/', report),
            None => {
                let Some(at) = utc(now) else {
                    return actions;
                };
                weather::format_positionless_wx(
                    report,
                    at.month() as u8,
                    at.day() as u8,
                    at.hour() as u8,
                    at.minute() as u8,
                )
            }
        };
        match wanted {
            WeatherFor::Beacon => self.announce(&mut actions, info),
            WeatherFor::Query => self.transmit_on_all_ports(&mut actions, info.into_bytes()),
        }
        actions
    }

    fn hears(&self, port: &str) -> bool {
        self.config.ports.is_empty() || self.config.ports.iter().any(|p| p == port)
    }

    fn announce(&self, actions: &mut Vec<Action>, info: String) {
        let path = self.config.beacon.as_ref().map(|b| b.path.as_slice()).unwrap_or(&[]);
        let is_line = beacon::format_tnc2_line(&self.config.id, &self.config.dst, path, &info);
        actions.push(Action::SendToIs { line: is_line });
        self.transmit_on_all_ports(actions, info.into_bytes());
    }

    /// Transmit data on all configured APRS ports (shared helper).
    fn transmit_on_all_ports(&self, actions: &mut Vec<Action>, info: Vec<u8>) {
        for port in &self.config.ports {
            actions.push(Action::TransmitRf { port: port.clone(), info: info.clone() });
        }
    }

    /// Per-second timer tick. Handles beacon, message retries, object TX,
    /// status beacons, and station aging.
    pub fn tick(&mut self, now: u64) -> Vec<Action> {
        let mut actions = Vec::new();

        // Message queue retries
        let msg_actions = self.messages.tick(now);
        for ma in msg_actions {
            match ma {
                MessageAction::SendMessage { addressee, text, msg_no } => {
                    let info = format!(":{}:{}{{{}", pad_addressee(&addressee), text, msg_no);
                    self.announce(&mut actions, info);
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

        if let Some(beacon) = &self.config.beacon
            && !self.config.rx_only
            && let Some(position) = self.position
        {
            let course = self.motion.as_ref().map(|m| f64::from(m.course));
            let now_due = match (&self.config.smart, self.beaconed) {
                (None, _) => due(&mut self.next_beacon, now, beacon.interval.as_secs()),
                (Some(_), None) => true,
                (Some(smart), Some((at, last_course))) => {
                    let speed = self.motion.as_ref().map_or(0.0, |m| m.speed);
                    let (every, _) = beacon::calculate_smart_beacon_interval(
                        smart,
                        speed,
                        course.unwrap_or(last_course),
                        last_course,
                    );
                    now.saturating_sub(at) >= u64::from(every)
                }
            };
            if now_due {
                self.beaconed = Some((now, course.unwrap_or_default()));
                let info = beacon::format_position_beacon(beacon, &position, self.motion.as_ref());
                self.announce(&mut actions, info);
            }
        }

        if !self.config.rx_only {
            let mut due_now = Vec::new();
            for beaconed in &mut self.objects {
                if now >= beaconed.next {
                    beaconed.next = now + beaconed.object.interval.as_secs();
                    due_now.push(object_report(&beaconed.object, ObjState::Live, now));
                }
            }
            for info in due_now {
                self.announce(&mut actions, info);
            }
        }

        if let Some(every) = self.config.weather
            && !self.config.rx_only
            && due(&mut self.next_weather, now, every.as_secs())
        {
            actions.push(Action::AskWeather(WeatherFor::Beacon));
        }

        // IGate status beacon (A7) — emitted hourly.
        if !self.config.rx_only && due(&mut self.next_status, now, STATUS_BEACON_INTERVAL) {
            let info =
                format!("<IGATE,MSG_CNT={},LOC_CNT={}", self.msg_gate_count, self.loc_heard_count,);
            let path = self.config.beacon.as_ref().map(|b| b.path.as_slice()).unwrap_or(&[]);
            let is_line = beacon::format_tnc2_line(&self.config.id, &self.config.dst, path, &info);
            actions.push(Action::SendToIs { line: is_line });
        }

        if due(&mut self.next_aging, now, STATION_AGING_INTERVAL) {
            self.stations.age_stations(now);
            self.dupe.expire(now);
            // Clean up old message gating records
            self.last_msg_gated
                .retain(|_, (ts, _)| now.saturating_sub(*ts) < POSITION_FOLLOWUP_SECS * 2);
        }

        actions
    }

    /// Queue a message to `addressee`; the tick sends it and retries it
    /// until it is acknowledged or gives up.  Returns the message number.
    pub fn queue_message(&mut self, addressee: &str, text: &str, now: u64) -> String {
        self.messages.queue_message(addressee, text, now)
    }

    /// Get station count.
    pub fn station_count(&self) -> usize {
        self.stations.count()
    }
}

struct Beaconed {
    object: AprsObject,
    next: u64,
}

/// Format an APRS object packet info field.
///
/// Format: `;NAME     *DDHHMMzDDmm.hhN/DDDmm.hhWCcomment` (alive)
///         `;NAME     _DDHHMMzDDmm.hhN/DDDmm.hhWCcomment` (killed)
fn object_report(object: &AprsObject, state: ObjState, now: u64) -> String {
    format!(
        ";{:<9}{}{}{}{}",
        object.name.as_str(),
        match state {
            ObjState::Live => '*',
            ObjState::Killed => '_',
        },
        zulu(now),
        crate::parse::position::encode_uncompressed(&object.position, object.symbol),
        object.comment,
    )
}

fn zulu(now: u64) -> String {
    utc(now)
        .map(|at| format!("{:02}{:02}{:02}z", at.day(), at.hour(), at.minute()))
        .unwrap_or_default()
}

fn utc(now: u64) -> Option<jiff::civil::DateTime> {
    let at = jiff::Timestamp::from_second(i64::try_from(now).ok()?).ok()?;
    Some(at.to_zoned(jiff::tz::TimeZone::UTC).datetime())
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
    use crate::types::Symbol;
    use std::time::Duration;

    fn test_config() -> Config {
        Config {
            id: "N0CALL-5".to_string(),
            ports: vec!["vhf0".to_owned()],
            beacon: Some(AprsBeacon { interval: Duration::from_secs(60), ..AprsBeacon::default() }),
            position: Some(Position::new(42.0, -72.0)),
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
        let actions = engine.process_rf_frame("W1AW", "APRS", &[], info, "vhf0", 1000);
        // Should at least try to gate to IS
        assert!(actions.iter().any(|a| matches!(a, Action::SendToIs { .. })));
        assert_eq!(engine.station_count(), 1);
    }

    #[test]
    fn test_engine_dupe_suppression() {
        let config = test_config();
        let mut engine = Engine::new(config);
        let info = b"!4200.00N/07200.00W#Test";
        engine.process_rf_frame("W1AW", "APRS", &[], info, "vhf0", 1000);
        let actions = engine.process_rf_frame("W1AW", "APRS", &[], info, "vhf0", 1001);
        // Duplicate should produce no actions
        assert!(actions.is_empty());
    }

    #[test]
    fn a_queued_message_is_sent_with_its_number_and_acknowledged_by_the_addressee() {
        let mut engine = Engine::new(test_config());
        assert_eq!(engine.queue_message("W1AW", "hello there", 1000), "1");
        let sent: Vec<String> = engine
            .tick(1000)
            .into_iter()
            .filter_map(|action| match action {
                Action::TransmitRf { port, info } => {
                    Some(format!("{port}: {}", String::from_utf8(info).unwrap()))
                }
                Action::SendToIs { line } => Some(format!("is: {line}")),
                Action::MessageDelivered { .. }
                | Action::MessageTimedOut { .. }
                | Action::AskWeather(_) => None,
            })
            .collect();
        assert_eq!(
            sent,
            [
                "is: N0CALL-5>APBPQR,WIDE1-1,WIDE2-1::W1AW     :hello there{1",
                "vhf0: :W1AW     :hello there{1",
            ]
        );
        let actions =
            engine.process_rf_frame("W1AW", "APRS", &[], b":N0CALL-5 :ack1", "vhf0", 1001);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::MessageDelivered { msg_no } if msg_no == "1")),
            "{actions:?}"
        );
        assert_eq!(engine.messages.pending_count(), 0);
    }

    #[test]
    fn test_engine_tick_beacon() {
        let config = Config {
            id: "N0CALL".to_string(),
            beacon: Some(AprsBeacon { interval: Duration::from_secs(2), ..AprsBeacon::default() }),
            position: Some(Position::new(42.0, -72.0)),
            ..Default::default()
        };
        let mut engine = Engine::new(config);
        let sends_beacon =
            |actions: Vec<Action>| actions.iter().any(|a| matches!(a, Action::SendToIs { .. }));
        assert!(!sends_beacon(engine.tick(100)), "the first tick sets the deadline");
        assert!(!sends_beacon(engine.tick(101)));
        assert!(sends_beacon(engine.tick(102)), "two seconds after the first tick");
        assert!(!sends_beacon(engine.tick(103)));
        assert!(sends_beacon(engine.tick(104)));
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
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", "vhf0", 1000);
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
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", "vhf0", 1000);

        // Gate a message from W2XX (creates last_msg_gated entry)
        let actions = engine.process_is_packet("W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);
        assert!(actions.iter().any(|a| matches!(a, Action::TransmitRf { .. })));

        // Now a position report from W2XX should also be gated (within 15 min),
        // to the port the message went out on, and nowhere else: W2XX has
        // never been heard on RF, so there is no other port to pick.
        let actions = engine.process_is_packet("W2XX>APRS,TCPIP*:!4200.00N/07200.00W#", 1100);
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert!(
            matches!(&actions[0], Action::TransmitRf { port, info }
                if port == "vhf0" && info == b"}W2XX>APRS,TCPIP,N0CALL-5*:!4200.00N/07200.00W#"),
            "{actions:?}"
        );
    }

    #[test]
    fn test_is_to_rf_position_followup_expired() {
        let config = test_config();
        let mut engine = Engine::new(config);

        // Hear W1AW on RF
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", "vhf0", 1000);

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
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", "vhf0", 1000);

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
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", "vhf0", 1000);
        engine.process_rf_frame("W2XX", "APRS", &[], b"!4200.00N/07200.00W#", "vhf0", 1000);

        // Message from W2XX (heard on RF) to W1AW should NOT be gated
        // because the sender was already heard on RF
        let actions = engine.process_is_packet("W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);
        assert!(
            actions.is_empty(),
            "Expected message from RF-heard sender NOT to be gated, but got: {:?}",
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
        let config = Config { id: "N0CALL".to_string(), rx_only: true, ..Default::default() };
        let engine = Engine::new(config);
        let actions = engine.handle_query("APRS?");
        assert!(actions.is_empty(), "RX-only engine should not respond to queries");
    }

    #[test]
    fn test_rf_query_triggers_response() {
        let config = test_config();
        let mut engine = Engine::new(config);
        let actions = engine.process_rf_frame("W1AW", "APRS", &[], b"?APRS?", "vhf0", 1000);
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
        let config = Config { id: "N0CALL".to_string(), ..Default::default() };
        let mut engine = Engine::new(config);
        let status_at = (0..=STATUS_BEACON_INTERVAL).find(|&i| {
            engine.tick(1000 + i).iter().any(
                |a| matches!(a, Action::SendToIs { line } if line.starts_with("N0CALL>") && line.contains(":<IGATE,")),
            )
        });
        assert_eq!(status_at, Some(STATUS_BEACON_INTERVAL));
    }

    #[test]
    fn test_loc_heard_count_increments() {
        let config = test_config();
        let mut engine = Engine::new(config);
        assert_eq!(engine.loc_heard_count, 0);
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", "vhf0", 1000);
        assert_eq!(engine.loc_heard_count, 1);
    }

    #[test]
    fn the_ports_aprs_is_configured_for_are_named() {
        let station = |ports: &[&str]| crate::config::AprsConfig {
            id: "N7LEM-9".into(),
            ports: ports.iter().map(|p| (*p).to_owned()).collect(),
            ..crate::config::AprsConfig::default()
        };
        let offered =
            |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).to_owned()).collect() };
        let ports = |engine: &Engine| engine.config().ports.clone();

        let engine = Engine::for_service(&station(&["vhf1"]), &offered(&["vhf0", "vhf1"]));
        assert_eq!(ports(&engine), ["vhf1"]);

        let engine = Engine::for_service(&station(&[]), &offered(&["vhf0", "vhf1"]));
        assert_eq!(
            ports(&engine),
            ["vhf0", "vhf1"],
            "naming no port is every port the engine offers"
        );

        let engine = Engine::for_service(&station(&["70cm"]), &offered(&["vhf0"]));
        assert_eq!(
            ports(&engine),
            ["70cm"],
            "the engine is the one that refuses a port it does not offer"
        );
    }

    #[test]
    fn a_configured_alias_is_digipeated_onto_the_cross_ports() {
        let station = crate::config::AprsConfig {
            id: "N7LEM-9".into(),
            ports: vec!["vhf".into(), "uhf".into()],
            digipeat: crate::config::AprsDigipeat {
                alias: vec![urf::types::station::Id::parse("RELAY").unwrap()],
                cross: vec![crate::config::AprsCross {
                    from: "vhf".into(),
                    to: vec!["vhf".into(), "uhf".into()],
                }],
                ..crate::config::AprsDigipeat::default()
            },
            ..crate::config::AprsConfig::default()
        };
        let mut engine = Engine::for_service(&station, &[]);
        let sent_on = |actions: Vec<Action>| -> Vec<String> {
            actions
                .into_iter()
                .filter_map(|a| match a {
                    Action::TransmitRf { port, .. } => Some(port),
                    _ => None,
                })
                .collect()
        };
        let info = b"!4200.00N/07200.00W#";
        assert_eq!(
            sent_on(engine.process_rf_frame("W1AW", "APRS", &["RELAY".into()], info, "vhf", 1000)),
            ["vhf", "uhf"]
        );
        assert_eq!(
            sent_on(engine.process_rf_frame("W2XX", "APRS", &["relay".into()], info, "uhf", 1000)),
            ["uhf"],
            "a port with no cross entry digipeats onto itself"
        );
        assert_eq!(
            sent_on(engine.process_rf_frame("W3XX", "APRS", &["OTHER".into()], info, "vhf", 1000)),
            Vec::<String>::new()
        );
    }

    const T: u64 = 1_800_000_000;

    fn with_an_object(rx_only: bool) -> Engine {
        Engine::for_service(
            &crate::config::AprsConfig {
                id: "N7LEM-9".into(),
                ports: vec!["vhf".into()],
                rx_only,
                objects: vec![crate::config::AprsObject {
                    name: crate::types::ObjectName::parse("LEMFEST").unwrap(),
                    position: Position::new(47.6, -122.3),
                    symbol: Symbol::new(b'/', b'E'),
                    comment: "Hamfest".into(),
                    interval: Duration::from_secs(600),
                }],
                ..crate::config::AprsConfig::default()
            },
            &[],
        )
    }

    fn said(actions: Vec<Action>) -> Vec<String> {
        actions
            .into_iter()
            .map(|action| match action {
                Action::TransmitRf { port, info } => {
                    format!("{port}: {}", String::from_utf8(info).unwrap())
                }
                Action::SendToIs { line } => format!("is: {line}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_configured_object_is_beaconed_from_the_first_tick_every_interval() {
        let mut engine = with_an_object(false);
        assert_eq!(
            said(engine.tick(T)),
            [
                "is: N7LEM-9>APBPQR:;LEMFEST  *150800z4736.00N/12218.00WEHamfest",
                "vhf: ;LEMFEST  *150800z4736.00N/12218.00WEHamfest",
            ]
        );
        assert_eq!(said(engine.tick(T + 599)), Vec::<String>::new());
        assert_eq!(
            said(engine.tick(T + 600)),
            [
                "is: N7LEM-9>APBPQR:;LEMFEST  *150810z4736.00N/12218.00WEHamfest",
                "vhf: ;LEMFEST  *150810z4736.00N/12218.00WEHamfest",
            ]
        );
    }

    #[test]
    fn a_killed_object_is_sent_once_as_killed_and_beaconed_no_more() {
        let mut engine = with_an_object(false);
        engine.tick(T);
        assert_eq!(
            engine.kill_object("LEMFEST", T + 60).map(said),
            Some(vec![
                "is: N7LEM-9>APBPQR:;LEMFEST  _150801z4736.00N/12218.00WEHamfest".to_owned(),
                "vhf: ;LEMFEST  _150801z4736.00N/12218.00WEHamfest".to_owned(),
            ])
        );
        assert_eq!(said(engine.tick(T + 600)), Vec::<String>::new());
        assert_eq!(engine.kill_object("LEMFEST", T + 601).map(said), None, "killed already");
        assert_eq!(engine.kill_object("NOSUCH", T + 601).map(said), None);
    }

    #[test]
    fn a_receive_only_station_sends_no_object() {
        let mut engine = with_an_object(true);
        assert_eq!(said(engine.tick(T)), Vec::<String>::new());
        assert_eq!(engine.kill_object("LEMFEST", T + 1).map(said), Some(vec![]));
    }

    fn weather_station(position: Option<Position>, rx_only: bool) -> Engine {
        Engine::for_service(
            &crate::config::AprsConfig {
                id: "N7LEM-9".into(),
                ports: vec!["vhf".into()],
                rx_only,
                position,
                weather: Some(crate::config::AprsWeather {
                    address: "http://127.0.0.1:50071".into(),
                    interval: Duration::from_secs(600),
                }),
                ..crate::config::AprsConfig::default()
            },
            &[],
        )
    }

    fn a_report() -> crate::types::WeatherReport {
        crate::types::WeatherReport {
            wind_dir: Some(180),
            wind_speed: Some(5),
            temperature: Some(72),
            ..Default::default()
        }
    }

    #[test]
    fn the_engine_asks_for_the_weather_every_interval() {
        let mut engine = weather_station(Some(Position::new(47.6, -122.3)), false);
        assert_eq!(said(engine.tick(T)), Vec::<String>::new());
        assert_eq!(said(engine.tick(T + 599)), Vec::<String>::new());
        assert_eq!(said(engine.tick(T + 600)), ["AskWeather(Beacon)"]);
        assert_eq!(said(engine.tick(T + 601)), Vec::<String>::new());
        assert_eq!(said(engine.tick(T + 1200)), ["AskWeather(Beacon)"]);
    }

    #[test]
    fn a_weather_query_asks_for_the_weather_and_none_without_a_server() {
        let mut engine = weather_station(None, false);
        assert_eq!(
            said(engine.process_rf_frame("W1AW", "APRS", &[], b"?WX?", "vhf", T)),
            ["AskWeather(Query)"]
        );
        let mut engine = Engine::for_service(
            &crate::config::AprsConfig {
                id: "N7LEM-9".into(),
                ports: vec!["vhf".into()],
                position: Some(Position::new(47.6, -122.3)),
                ..crate::config::AprsConfig::default()
            },
            &[],
        );
        assert_eq!(
            said(engine.process_rf_frame("W1AW", "APRS", &[], b"?WX?", "vhf", T)),
            Vec::<String>::new()
        );
        assert_eq!(said(engine.tick(T + 7200)), Vec::<String>::new());
    }

    #[test]
    fn a_weather_report_is_beaconed_at_the_stations_position() {
        let engine = weather_station(Some(Position::new(47.6, -122.3)), false);
        assert_eq!(
            said(engine.weather(&a_report(), WeatherFor::Beacon, T)),
            [
                "is: N7LEM-9>APBPQR:!4736.00N/12218.00W_180/005t072",
                "vhf: !4736.00N/12218.00W_180/005t072",
            ]
        );
        assert_eq!(
            said(engine.weather(&a_report(), WeatherFor::Query, T)),
            ["vhf: !4736.00N/12218.00W_180/005t072"],
            "an answer to ?WX? goes out on the air alone"
        );
    }

    #[test]
    fn a_station_with_no_position_beacons_positionless_weather() {
        let engine = weather_station(None, false);
        assert_eq!(
            said(engine.weather(&a_report(), WeatherFor::Beacon, T)),
            ["is: N7LEM-9>APBPQR:_01150800180/005t072", "vhf: _01150800180/005t072"]
        );
        let engine = weather_station(None, true);
        assert_eq!(said(engine.weather(&a_report(), WeatherFor::Beacon, T)), Vec::<String>::new());
    }

    fn configured(aprs: &str) -> Engine {
        let daemon = crate::config::Daemon::parse(&format!(
            "daemon {{ address unix \"/run/ukza/sessions.sock\" }}\n\
             serve {{ address tcp \"127.0.0.1\" 60053 }}\n\
             aprs {{\n{aprs}\n}}\n"
        ))
        .unwrap();
        Engine::for_service(&daemon.aprs, &[])
    }

    fn mobile() -> Engine {
        configured(
            r#"id "N7LEM-9"
            ports "vhf"
            beacon { path; symbol "/" ">" }
            gps { address tcp "127.0.0.1" 2947 }"#,
        )
    }

    fn at(sentence: &str) -> crate::gps::Fix {
        crate::gps::fix(sentence).unwrap()
    }

    const STOPPED: &str = "$GPRMC,123520,A,4736.000,N,12218.000,W,000.0,,150127,,,A*45";
    const EAST_AT_70: &str = "$GPRMC,123520,A,4736.000,N,12218.000,W,070.0,090.0,150127,,,A*65";
    const SOUTH_AT_30: &str = "$GPRMC,123540,A,4736.000,N,12218.000,W,030.0,180.0,150127,,,A*67";

    #[test]
    fn a_station_with_no_fix_and_no_position_beacons_nothing() {
        let mut engine = mobile();
        for now in [T, T + 1, T + 1800] {
            assert_eq!(said(engine.tick(now)), Vec::<String>::new());
        }
        engine.fix(at(STOPPED));
        assert_eq!(
            said(engine.tick(T + 1801)),
            ["is: N7LEM-9>APBPQR:!4736.00N/12218.00W>", "vhf: !4736.00N/12218.00W>"]
        );
    }

    #[test]
    fn a_stopped_station_beacons_at_the_slow_rate() {
        let mut engine = mobile();
        engine.fix(at(STOPPED));
        assert_eq!(said(engine.tick(T)).len(), 2);
        assert_eq!(said(engine.tick(T + 1799)), Vec::<String>::new());
        assert_eq!(said(engine.tick(T + 1800)).len(), 2);
    }

    #[test]
    fn a_fast_station_beacons_its_course_and_speed_at_the_fast_rate() {
        let mut engine = mobile();
        engine.fix(at(EAST_AT_70));
        assert_eq!(
            said(engine.tick(T)),
            ["is: N7LEM-9>APBPQR:!4736.00N/12218.00W>090/070", "vhf: !4736.00N/12218.00W>090/070"]
        );
        assert_eq!(said(engine.tick(T + 59)), Vec::<String>::new());
        assert_eq!(said(engine.tick(T + 60)).len(), 2);
    }

    #[test]
    fn a_turn_beacons_once_the_turn_time_has_passed() {
        let mut engine = mobile();
        engine.fix(at(EAST_AT_70));
        engine.tick(T);
        engine.fix(at(SOUTH_AT_30));
        assert_eq!(said(engine.tick(T + 14)), Vec::<String>::new());
        assert_eq!(
            said(engine.tick(T + 15)),
            ["is: N7LEM-9>APBPQR:!4736.00N/12218.00W>180/030", "vhf: !4736.00N/12218.00W>180/030"]
        );
        assert_eq!(said(engine.tick(T + 16)), Vec::<String>::new(), "a turn is turned once");
    }

    #[test]
    fn a_fixed_station_beacons_its_position_every_interval() {
        let mut engine = configured(
            r#"id "N7LEM-9"
            ports "vhf"
            position 47.6 -122.3
            beacon { interval "10m"; path; phg "5130" }"#,
        );
        engine.fix(at(EAST_AT_70));
        assert_eq!(said(engine.tick(T)), Vec::<String>::new());
        assert_eq!(
            said(engine.tick(T + 600)),
            ["is: N7LEM-9>APBPQR:!4736.00N/12218.00W#PHG5130", "vhf: !4736.00N/12218.00W#PHG5130"],
            "a fix without a GPS feed configured moves nothing"
        );
    }

    #[test]
    fn test_msg_gate_count_increments() {
        let config = test_config();
        let mut engine = Engine::new(config);
        assert_eq!(engine.msg_gate_count, 0);
        // Hear W1AW on RF so it's in station DB
        engine.process_rf_frame("W1AW", "APRS", &[], b"!4200.00N/07200.00W#", "vhf0", 1000);
        // Gate a message from IS addressed to W1AW
        engine.process_is_packet("W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);
        assert_eq!(engine.msg_gate_count, 1);
    }
}
