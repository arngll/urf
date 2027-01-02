// SPDX-License-Identifier: ISC

//! The APRS igate, which combines the station database, duplicate filter,
//! messaging, beacons and gating.

use std::collections::HashMap;

use bytes::Bytes;

use crate::beacon;
#[cfg(test)]
use crate::config::AprsBeacon;
use crate::config::AprsConfig;
use crate::config::AprsObject;
use crate::dupe::DupeFilter;
use crate::gate;
use crate::messaging::{MessageAction, MessageQueue};
use crate::parse;
use crate::station::StationDb;
use crate::types::{Message, MessageText, ObjState, Payload};
use crate::weather;
use aprsd_client::{CourseSpeed, Hop, Path, Tnc2};
use urf::ax25;
use urf::geo::Position;
use urf::port;

/// How recently a station must have been heard on RF to count as local
/// (40 minutes).
const GATE_TIME_LIMIT: u64 = 40 * 60;

/// Time window for gating position reports after a message was gated (15 minutes).
const POSITION_FOLLOWUP_SECS: u64 = 900;

/// Interval between IGate status beacons (1 hour).
const STATUS_BEACON_INTERVAL: u64 = 3600;

/// How often the station table is aged and the dupe filter expired.
const STATION_AGING_INTERVAL: u64 = 60;

/// Returns whether the deadline in `next` has been reached, and if so sets
/// the next one `every` seconds from `now`.  A deadline not yet set is also
/// set that way, and is not due.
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

/// Actions produced by the APRS igate for the I/O layer.
#[derive(Debug)]
pub enum Action {
    /// Send a frame on RF (specified port).
    TransmitRf {
        port: port::Name,
        via: ax25::wire::Path,
        info: Vec<u8>,
    },
    /// Send a line to APRS-IS.
    SendToIs {
        line: Bytes,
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

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("aprsd is configured to receive only")]
pub struct ReceiveOnly;

/// The state of the APRS igate.
pub struct Igate {
    config: AprsConfig,
    pub stations: StationDb,
    dupe: DupeFilter,
    pub messages: MessageQueue,
    next_beacon: Option<u64>,
    next_aging: Option<u64>,
    enabled: bool,
    /// When we last gated a message from each source callsign, and to which
    /// port.  Position reports that follow within `POSITION_FOLLOWUP_SECS`
    /// are gated to the same port.
    last_msg_gated: HashMap<String, (u64, port::Name)>,
    /// Active APRS objects managed by this station.
    objects: Vec<Beaconed>,
    /// Number of messages gated from IS to RF, for the status beacon.
    pub msg_gate_count: u32,
    /// When the IGate status beacon is next due.
    next_status: Option<u64>,
    next_weather: Option<u64>,
    position: Option<Position>,
    motion: Option<CourseSpeed>,
    beaconed: Option<(u64, f64)>,
}

impl Igate {
    /// Create an igate from the `aprs` block.  If the block names no
    /// ports, the igate uses all the `offered` ones.
    pub fn for_service(a: &AprsConfig, offered: &[port::Name]) -> Self {
        let ports = if a.ports.is_empty() { offered.to_vec() } else { a.ports.clone() };
        Self::new(AprsConfig { ports, ..a.clone() })
    }

    pub fn new(config: AprsConfig) -> Self {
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

    pub fn config(&self) -> &AprsConfig {
        &self.config
    }

    /// Process a frame received on RF, where `info` is its raw AX.25
    /// information field.
    ///
    /// Returns the actions to carry out, such as gating the packet to
    /// APRS-IS, acknowledging a message or responding to a query.
    pub fn process_rf_frame(
        &mut self,
        source: &str,
        dst: &str,
        path: &Path,
        info: &[u8],
        port: &port::Name,
        now: u64,
    ) -> Vec<Action> {
        let mut actions = Vec::new();

        if !self.hears(port) {
            return actions;
        }

        let info = info.split(|b| matches!(b, b'\r' | b'\n')).next().unwrap_or_default();

        if self.dupe.is_duplicate(source, info, now) {
            return actions;
        }

        let Ok(payload) = parse::parse_aprs_payload(dst.as_bytes(), info) else {
            return actions;
        };

        self.stations.process_packet(source, &payload, Some(port), now);

        // Handle queries
        if let Payload::Query { ref query_type } = payload {
            let query_actions = self.handle_query(query_type, now);
            actions.extend(query_actions);
        }

        // Handle messages addressed to us
        actions.extend(self.process_rf_message(source, &payload, port, now));

        // Gate RF → IS
        let heard = Tnc2 {
            src: source.to_owned(),
            dst: dst.to_owned(),
            path: path.clone(),
            info: Bytes::copy_from_slice(info),
        };
        if let Some(gated) = gate::gate_rf_to_is(heard, &self.config) {
            actions.push(Action::SendToIs { line: gated.to_bytes() });
        }

        actions
    }

    /// Process a received APRS-IS packet (TNC2 format line).
    ///
    /// Implements IS-to-RF gating per the APRS IGate specification.  Packets
    /// with TCPXX, NOGATE or RFONLY in the path are never gated.  Otherwise:
    /// 1. A message is gated to RF if the addressee was heard on RF within
    ///    the time limit and the sender was not.
    /// 2. For 15 minutes after a message is gated, position reports from its
    ///    sender are gated too.
    pub fn process_is_packet(&mut self, line: &[u8], now: u64) -> Vec<Action> {
        let mut actions = Vec::new();

        // Parse TNC2 line: SOURCE>DEST,path:info
        let Ok(Tnc2 { src: source, dst, path, info }) = Tnc2::try_from(line.trim_ascii_start())
        else {
            return actions;
        };

        if let Ok(payload) = parse::parse_aprs_payload(dst.as_bytes(), &info) {
            self.stations.process_packet(&source, &payload, None, now);
            if self.is_addressee(&payload) {
                if self.dupe.is_duplicate(&source, &info, now) {
                    return actions;
                }
                return self.process_message(&source, &payload, None);
            }
        }

        if self.config.rx_only {
            return actions;
        }

        if gate::names_any(&path, &["TCPXX", "NOGATE", "RFONLY"]) {
            return actions;
        }

        // Don't gate third-party traffic
        if info.starts_with(b"}") {
            return actions;
        }

        if self.dupe.is_duplicate(&source, &info, now) {
            return actions;
        }

        let my_id = &self.config.id;

        let mut gate_port: Option<port::Name> = None;

        // 1. Message gating
        if let Some(addressee) = addressee(&info) {
            // Don't gate messages addressed to us
            if addressee.eq_ignore_ascii_case(my_id) {
                return actions;
            }

            // Don't gate if the sender was recently heard on RF
            let sender_on_rf = self
                .stations
                .heard_on_rf(now, GATE_TIME_LIMIT)
                .any(|s| s.id.eq_ignore_ascii_case(&source));
            if sender_on_rf {
                return actions;
            }

            // Gate only if the addressee was recently heard on RF
            let addr_station = self
                .stations
                .heard_on_rf(now, GATE_TIME_LIMIT)
                .find(|s| s.id.eq_ignore_ascii_case(addressee));

            if let Some(stn) = addr_station
                && let Some(port) = &stn.last_port
            {
                gate_port = Some(port.clone());
                self.msg_gate_count = self.msg_gate_count.saturating_add(1);
                self.last_msg_gated.insert(source.to_uppercase(), (now, port.clone()));
            }
        }

        // 2. Position follow-up gating: if a message from this station was
        // recently gated, also gate its position reports so the addressee can
        // see them.
        if gate_port.is_none() && is_position_report(&info) {
            let source_upper = source.to_uppercase();
            if let Some((last_msg_time, port)) = self.last_msg_gated.get(&source_upper)
                && now.saturating_sub(*last_msg_time) < POSITION_FOLLOWUP_SECS
            {
                gate_port = Some(port.clone());
            }
        }

        if let Some(port) = gate_port {
            let inner = [("TCPIP", true), (my_id.as_str(), true)]
                .map(|(call, repeated)| Hop { call: call.to_owned(), repeated });
            let relayed = Tnc2 { src: source, dst, path: Path(inner.to_vec()), info };
            let mut wrapped = b"}".to_vec();
            wrapped.extend_from_slice(&relayed.to_bytes());
            let relay = self.config.igate.as_ref();
            let via = relay.map_or(ax25::wire::Path::DIRECT, |igate| igate.path.clone());
            // Transmit on the port where the addressee was heard
            actions.push(Action::TransmitRf { port, via, info: wrapped });
        }

        actions
    }

    fn process_rf_message(
        &mut self,
        source: &str,
        payload: &Payload,
        port: &port::Name,
        now: u64,
    ) -> Vec<Action> {
        match payload {
            Payload::ThirdParty { packet, inner } if self.is_addressee(inner) => {
                if self.dupe.is_duplicate(&packet.src, &packet.info, now) {
                    return Vec::new();
                }
                self.process_message(&packet.src, inner, Some(port))
            }
            _ if self.is_addressee(payload) => self.process_message(source, payload, Some(port)),
            _ => Vec::new(),
        }
    }

    fn is_addressee(&self, payload: &Payload) -> bool {
        match payload {
            Payload::Message(Message { addressee, .. })
            | Payload::MessageAck { addressee, .. }
            | Payload::MessageRej { addressee, .. } => {
                addressee.eq_ignore_ascii_case(&self.config.id)
            }
            _ => false,
        }
    }

    fn process_message(
        &mut self,
        source: &str,
        payload: &Payload,
        port: Option<&port::Name>,
    ) -> Vec<Action> {
        let message_actions = match payload {
            Payload::Message(Message { text, identifier, reply_ack, .. }) => {
                let mut actions =
                    self.messages.process_incoming_message(source, text, identifier.as_deref());
                if let Some(msg_no) = reply_ack {
                    actions.extend(self.messages.process_ack(msg_no));
                }
                actions
            }
            Payload::MessageAck { msg_no, .. } => self.messages.process_ack(msg_no),
            Payload::MessageRej { msg_no, .. } => self.messages.process_rej(msg_no),
            _ => Vec::new(),
        };
        let mut actions = Vec::new();
        for action in message_actions {
            match action {
                MessageAction::SendAck { addressee, identifier } if !self.config.rx_only => {
                    let info = format!(":{}:ack{identifier}", pad_addressee(&addressee));
                    actions.push(self.send_back(port, info));
                }
                MessageAction::Delivered { msg_no } => {
                    actions.push(Action::MessageDelivered { msg_no });
                }
                _ => {}
            }
        }
        actions
    }

    fn send_back(&self, port: Option<&port::Name>, info: String) -> Action {
        match port {
            Some(port) => {
                Action::TransmitRf { port: port.clone(), via: self.path(), info: info.into_bytes() }
            }
            None => Action::SendToIs { line: self.beaconed(info.as_bytes()) },
        }
    }

    /// Kill an existing APRS object, by transmitting it once as killed and
    /// removing it.  Returns `None` if there is no object of that name.
    pub fn kill_object(&mut self, name: &str, now: u64) -> Option<Vec<Action>> {
        let at = self.objects.iter().position(|b| b.object.name.as_str() == name)?;
        let Beaconed { object, .. } = self.objects.remove(at);
        let mut actions = Vec::new();
        if !self.config.rx_only {
            self.announce(&mut actions, object_report(&object, ObjState::Killed, now));
        }
        Some(actions)
    }

    /// Handle an APRS query and produce response actions.
    ///
    /// Supported queries:
    /// - `?APRS?` — respond with position beacon.
    /// - `?WX?` — ask the weather server for a report, if one is configured.
    /// - `?IGATE?` — respond with IGate status.
    pub fn handle_query(&self, query_type: &str, now: u64) -> Vec<Action> {
        let mut actions = Vec::new();

        if self.config.rx_only {
            return actions;
        }

        if query_type.starts_with("APRS?") {
            if let (Some(beacon), Some(position)) = (&self.config.beacon, &self.position) {
                let info = beacon::format_position_beacon(beacon, position, self.motion.as_ref());
                self.transmit_on_all_ports(&mut actions, info.as_bytes());
            }
        } else if query_type.starts_with("WX?") {
            if self.config.weather.is_some() {
                actions.push(Action::AskWeather(WeatherFor::Query));
            }
        } else if query_type.starts_with("IGATE?") {
            self.transmit_on_all_ports(&mut actions, self.status(now).as_bytes());
        }

        actions
    }

    fn status(&self, now: u64) -> String {
        let local = self.stations.heard_on_rf(now, GATE_TIME_LIMIT).count();
        format!("<IGATE,MSG_CNT={},LOC_CNT={local}", self.msg_gate_count)
    }

    pub fn fix(&mut self, fix: crate::gps::Fix) {
        if self.config.gps.is_none() {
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
        let Some(info) = self.weather_info(report, now) else {
            return actions;
        };
        match wanted {
            WeatherFor::Beacon => self.announce(&mut actions, &info),
            WeatherFor::Query => self.transmit_on_all_ports(&mut actions, info.as_bytes()),
        }
        actions
    }

    fn weather_info(&self, report: &crate::types::WeatherReport, now: u64) -> Option<String> {
        if let Some(position) = &self.position {
            return Some(weather::format_wx_position(position, report));
        }
        moment(now).map(|at| weather::format_positionless_wx(report, at))
    }

    fn hears(&self, port: &port::Name) -> bool {
        self.config.ports.is_empty() || self.config.ports.contains(port)
    }

    fn path(&self) -> ax25::wire::Path {
        self.config.beacon.as_ref().map_or(ax25::wire::Path::DIRECT, |beacon| beacon.path.clone())
    }

    fn beaconed(&self, info: &[u8]) -> Bytes {
        let line = Tnc2 {
            src: self.config.id.clone(),
            dst: self.config.dest.clone(),
            path: Path(vec![Hop { call: "TCPIP".to_owned(), repeated: true }]),
            info: Bytes::copy_from_slice(info),
        };
        line.to_bytes()
    }

    fn announce(&self, actions: &mut Vec<Action>, info: impl AsRef<[u8]>) {
        let info = info.as_ref();
        actions.push(Action::SendToIs { line: self.beaconed(info) });
        self.transmit_on_all_ports(actions, info);
    }

    /// Transmit data on all configured APRS ports.
    fn transmit_on_all_ports(&self, actions: &mut Vec<Action>, info: &[u8]) {
        for port in &self.config.ports {
            actions.push(Action::TransmitRf {
                port: port.clone(),
                via: self.path(),
                info: info.to_vec(),
            });
        }
    }

    /// Do the work that is due at `now`: message retries, the position,
    /// object and status beacons, requests for the weather, and the aging
    /// of the station table.  This is called once a second.
    pub fn tick(&mut self, now: u64) -> Vec<Action> {
        let mut actions = Vec::new();

        let msg_actions = self.messages.tick(now);
        for ma in msg_actions {
            match ma {
                MessageAction::SendMessage { addressee, text, msg_no } => {
                    let to = format!(":{}:", pad_addressee(&addressee));
                    let info = [to.as_bytes(), text.as_bytes(), b"{", msg_no.as_bytes()].concat();
                    self.announce(&mut actions, &info);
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
            let course = self.motion.as_ref().map(|m| f64::from(m.course.degrees()));
            let now_due = match (self.config.gps.as_ref().map(|gps| &gps.smart), self.beaconed) {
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
                self.announce(&mut actions, &info);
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
                self.announce(&mut actions, &info);
            }
        }

        if let Some(weather) = &self.config.weather
            && !self.config.rx_only
            && due(&mut self.next_weather, now, weather.interval.as_secs())
        {
            actions.push(Action::AskWeather(WeatherFor::Beacon));
        }

        // IGate status beacon, sent hourly
        if !self.config.rx_only && due(&mut self.next_status, now, STATUS_BEACON_INTERVAL) {
            actions.push(Action::SendToIs { line: self.beaconed(self.status(now).as_bytes()) });
        }

        if due(&mut self.next_aging, now, STATION_AGING_INTERVAL) {
            self.stations.age_stations(now);
            self.dupe.expire(now);
            self.last_msg_gated
                .retain(|_, (ts, _)| now.saturating_sub(*ts) < POSITION_FOLLOWUP_SECS * 2);
        }

        actions
    }

    /// Queue a message to `addressee` and return its message number.
    /// [`tick`](Self::tick) sends it, and retries until it is acknowledged,
    /// rejected or timed out.
    pub fn queue_message(
        &mut self,
        addressee: &str,
        text: MessageText,
        now: u64,
    ) -> Result<String, ReceiveOnly> {
        if self.config.rx_only {
            return Err(ReceiveOnly);
        }
        Ok(self.messages.queue_message(addressee, text, now))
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
    moment(now).map(|at| urf::time::utc(at, "%d%H%Mz")).unwrap_or_default()
}

fn moment(now: u64) -> Option<jiff::Timestamp> {
    jiff::Timestamp::from_second(i64::try_from(now).ok()?).ok()
}

fn addressee(info: &[u8]) -> Option<&str> {
    let message = info.strip_prefix(b":")?;
    let end = message.iter().position(|&b| b == b':')?;
    std::str::from_utf8(&message[..end]).ok().map(str::trim)
}

/// Check whether an APRS info field is a position report.
///
/// Position reports start with `!`, `/`, `=`, or `@` per the APRS spec.
fn is_position_report(info: &[u8]) -> bool {
    matches!(info.first(), Some(b'!') | Some(b'/') | Some(b'=') | Some(b'@'))
}

/// Pad an APRS addressee to 9 characters.
fn pad_addressee(call: &str) -> String {
    format!("{call:<9}")
}

#[cfg(test)]
mod tests {
    fn port(name: &str) -> urf::port::Name {
        name.parse().unwrap()
    }

    fn text(octets: &[u8]) -> &str {
        std::str::from_utf8(octets).unwrap()
    }

    use super::*;
    use aprsd_client::Symbol;
    use bstr::BString;
    use std::time::Duration;
    use urf::station::Id;

    fn message(text: &[u8]) -> MessageText {
        MessageText::try_from(BString::from(text)).unwrap()
    }

    fn test_config() -> AprsConfig {
        AprsConfig {
            id: "N0CALL-5".to_string(),
            ports: vec![port("vhf0")],
            beacon: Some(AprsBeacon { interval: Duration::from_secs(60), ..AprsBeacon::default() }),
            position: Some(Position::new(42.0, -72.0)),
            ..Default::default()
        }
    }

    #[test]
    fn test_pad_addressee() {
        assert_eq!(pad_addressee("W1AW"), "W1AW     ");
        assert_eq!(pad_addressee("W1AW-5"), "W1AW-5   ");
    }

    #[test]
    fn test_igate_process_rf() {
        let config = test_config();
        let mut igate = Igate::new(config);
        let info = b"!4200.00N/07200.00W#Test";
        let actions =
            igate.process_rf_frame("W1AW", "APRS", &Path::default(), info, &port("vhf0"), 1000);
        assert!(actions.iter().any(|a| matches!(a, Action::SendToIs { .. })));
        assert_eq!(igate.stations.count(), 1);
    }

    #[test]
    fn test_igate_dupe_suppression() {
        let config = test_config();
        let mut igate = Igate::new(config);
        let info = b"!4200.00N/07200.00W#Test";
        igate.process_rf_frame("W1AW", "APRS", &Path::default(), info, &port("vhf0"), 1000);
        let actions =
            igate.process_rf_frame("W1AW", "APRS", &Path::default(), info, &port("vhf0"), 1001);
        // Duplicate should produce no actions
        assert!(actions.is_empty());
    }

    #[test]
    fn a_queued_message_that_is_not_utf_8_is_sent_octet_for_octet() {
        let mut igate = Igate::new(test_config());
        assert_eq!(igate.queue_message("W1AW", message(b"Tr\xE8s bien"), 1000), Ok("1".to_owned()));
        let transmitted: Vec<Bytes> = igate
            .tick(1000)
            .into_iter()
            .filter_map(|action| match action {
                Action::TransmitRf { info, .. } => Some(info.into()),
                Action::SendToIs { .. }
                | Action::MessageDelivered { .. }
                | Action::MessageTimedOut { .. }
                | Action::AskWeather(_) => None,
            })
            .collect();
        assert_eq!(transmitted, [&b":W1AW     :Tr\xE8s bien{1"[..]]);
    }

    #[test]
    fn a_queued_message_is_sent_with_its_number_and_acknowledged_by_the_addressee() {
        let mut igate = Igate::new(test_config());
        assert_eq!(igate.queue_message("W1AW", message(b"hello there"), 1000), Ok("1".to_owned()));
        let sent: Vec<String> = igate
            .tick(1000)
            .into_iter()
            .filter_map(|action| match action {
                Action::TransmitRf { port, info, .. } => {
                    Some(format!("{port}: {}", String::from_utf8(info).unwrap()))
                }
                Action::SendToIs { line } => Some(format!("is: {}", text(&line))),
                Action::MessageDelivered { .. }
                | Action::MessageTimedOut { .. }
                | Action::AskWeather(_) => None,
            })
            .collect();
        assert_eq!(
            sent,
            [
                "is: N0CALL-5>APBPQR,TCPIP*::W1AW     :hello there{1",
                "vhf0: :W1AW     :hello there{1",
            ]
        );
        let actions = igate.process_rf_frame(
            "W1AW",
            "APRS",
            &Path::default(),
            b":N0CALL-5 :ack1",
            &port("vhf0"),
            1001,
        );
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::MessageDelivered { msg_no } if msg_no == "1")),
            "{actions:?}"
        );
        assert_eq!(igate.messages.pending_count(), 0);
    }

    #[test]
    fn test_igate_tick_beacon() {
        let config = AprsConfig {
            id: "N0CALL".to_string(),
            beacon: Some(AprsBeacon { interval: Duration::from_secs(2), ..AprsBeacon::default() }),
            position: Some(Position::new(42.0, -72.0)),
            ..Default::default()
        };
        let mut igate = Igate::new(config);
        let sends_beacon =
            |actions: Vec<Action>| actions.iter().any(|a| matches!(a, Action::SendToIs { .. }));
        assert!(!sends_beacon(igate.tick(100)), "the first tick sets the deadline");
        assert!(!sends_beacon(igate.tick(101)));
        assert!(sends_beacon(igate.tick(102)), "two seconds after the first tick");
        assert!(!sends_beacon(igate.tick(103)));
        assert!(sends_beacon(igate.tick(104)));
    }

    #[test]
    fn test_igate_is_packet() {
        let config = test_config();
        let mut igate = Igate::new(config);
        let actions = igate.process_is_packet(b"W2XX>APRS,TCPIP*:!4200.00N/07200.00W#", 1000);
        // Position packet from IS should not be gated to RF
        assert!(actions.is_empty());
        assert_eq!(igate.stations.count(), 1);
    }

    #[test]
    fn test_igate_disabled() {
        let config = AprsConfig::default(); // empty call = disabled
        let igate = Igate::new(config);
        assert!(!igate.enabled());
    }

    #[test]
    fn test_is_position_report() {
        assert!(is_position_report(b"!4200.00N/07200.00W#"));
        assert!(is_position_report(b"/092345z4903.50N/07201.75W>"));
        assert!(is_position_report(b"=4903.50N/07201.75W-"));
        assert!(is_position_report(b"@092345z4903.50N/07201.75W_"));
        assert!(!is_position_report(b":W1AW     :Hello{123"));
        assert!(!is_position_report(b">status"));
        assert!(!is_position_report(b""));
    }

    #[test]
    fn test_is_to_rf_message_gating() {
        let config = test_config();
        let mut igate = Igate::new(config);

        // First, hear W1AW on RF so it's in the station DB with a port
        igate.process_rf_frame(
            "W1AW",
            "APRS",
            &Path::default(),
            b"!4200.00N/07200.00W#",
            &port("vhf0"),
            1000,
        );
        assert_eq!(igate.stations.count(), 1);

        // Now receive a message from IS addressed to W1AW
        let actions = igate.process_is_packet(b"W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);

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
        let mut igate = Igate::new(config);

        // Hear W1AW on RF
        igate.process_rf_frame(
            "W1AW",
            "APRS",
            &Path::default(),
            b"!4200.00N/07200.00W#",
            &port("vhf0"),
            1000,
        );

        // Gate a message from W2XX (creates last_msg_gated entry)
        let actions = igate.process_is_packet(b"W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);
        assert!(actions.iter().any(|a| matches!(a, Action::TransmitRf { .. })));

        // A position report from W2XX within 15 minutes is also gated, and
        // only to the port on which the message was sent.
        let actions = igate.process_is_packet(b"W2XX>APRS,TCPIP*:!4200.00N/07200.00W#", 1100);
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert!(
            matches!(&actions[0], Action::TransmitRf { port, info, .. }
                if port == "vhf0" && info == b"}W2XX>APRS,TCPIP,N0CALL-5*:!4200.00N/07200.00W#"),
            "{actions:?}"
        );
    }

    #[test]
    fn test_is_to_rf_position_followup_expired() {
        let config = test_config();
        let mut igate = Igate::new(config);

        // Hear W1AW on RF
        igate.process_rf_frame(
            "W1AW",
            "APRS",
            &Path::default(),
            b"!4200.00N/07200.00W#",
            &port("vhf0"),
            1000,
        );

        // Gate a message from W2XX
        igate.process_is_packet(b"W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);

        // After 15+ minutes, position reports should NOT be gated
        let actions = igate.process_is_packet(
            b"W2XX>APRS,TCPIP*:!4200.00N/07200.00W#",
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
        let mut igate = Igate::new(config);

        // Hear W1AW on RF
        igate.process_rf_frame(
            "W1AW",
            "APRS",
            &Path::default(),
            b"!4200.00N/07200.00W#",
            &port("vhf0"),
            1000,
        );

        // Message with NOGATE in path should not be gated
        let actions =
            igate.process_is_packet(b"W2XX>APRS,TCPIP*,NOGATE::W1AW     :Hello{123", 1001);
        assert!(actions.is_empty());
    }

    #[test]
    fn test_is_to_rf_sender_heard_on_rf() {
        let config = test_config();
        let mut igate = Igate::new(config);

        // Hear both W1AW and W2XX on RF
        igate.process_rf_frame(
            "W1AW",
            "APRS",
            &Path::default(),
            b"!4200.00N/07200.00W#",
            &port("vhf0"),
            1000,
        );
        igate.process_rf_frame(
            "W2XX",
            "APRS",
            &Path::default(),
            b"!4200.00N/07200.00W#",
            &port("vhf0"),
            1000,
        );

        // A message from W2XX to W1AW is not gated, because W2XX was heard
        // on RF.
        let actions = igate.process_is_packet(b"W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);
        assert!(
            actions.is_empty(),
            "Expected message from RF-heard sender NOT to be gated, but got: {:?}",
            actions,
        );
    }

    #[test]
    fn test_handle_query_aprs() {
        let config = test_config();
        let igate = Igate::new(config);
        let actions = igate.handle_query("APRS?", 1000);
        assert!(
            actions.iter().any(|a| matches!(a, Action::TransmitRf { .. })),
            "Expected position beacon response",
        );
    }

    #[test]
    fn test_handle_query_igate() {
        let config = test_config();
        let igate = Igate::new(config);
        let actions = igate.handle_query("IGATE?", 1000);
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
        let igate = Igate::new(config);
        let actions = igate.handle_query("WX?", 1000);
        // No weather server is configured, so there are no actions.
        assert!(actions.is_empty());
    }

    #[test]
    fn test_handle_query_rx_only() {
        let config = AprsConfig { id: "N0CALL".to_string(), rx_only: true, ..Default::default() };
        let igate = Igate::new(config);
        let actions = igate.handle_query("APRS?", 1000);
        assert!(actions.is_empty(), "RX-only igate should not respond to queries");
    }

    #[test]
    fn test_rf_query_triggers_response() {
        let config = test_config();
        let mut igate = Igate::new(config);
        let actions = igate.process_rf_frame(
            "W1AW",
            "APRS",
            &Path::default(),
            b"?APRS?",
            &port("vhf0"),
            1000,
        );
        // The query is answered with a position beacon.
        assert!(
            actions.iter().any(|a| matches!(a, Action::TransmitRf { .. })),
            "Expected query response, got: {:?}",
            actions,
        );
    }

    #[test]
    fn test_status_beacon_hourly() {
        let config = AprsConfig { id: "N0CALL".to_string(), ..Default::default() };
        let mut igate = Igate::new(config);
        let status_at = (0..=STATUS_BEACON_INTERVAL).find(|&i| {
            said(igate.tick(1000 + i))
                .iter()
                .any(|line| line.starts_with("is: N0CALL>") && line.contains(":<IGATE,"))
        });
        assert_eq!(status_at, Some(STATUS_BEACON_INTERVAL));
    }

    #[test]
    fn the_status_counts_each_station_heard_on_rf_in_the_last_40_minutes() {
        let mut igate = Igate::new(test_config());
        for (source, info, at) in
            [("W1AW", b">first ", 1000), ("W1AW", b">second", 1001), ("W2XX", b">hello ", 1002)]
        {
            igate.process_rf_frame(source, "APRS", &Path::default(), info, &port("vhf0"), at);
        }
        igate.process_is_packet(b"W3XX>APRS,TCPIP*:>hello", 1003);
        assert_eq!(said(igate.handle_query("IGATE?", 1003)), ["vhf0: <IGATE,MSG_CNT=0,LOC_CNT=2"]);
        assert_eq!(
            said(igate.handle_query("IGATE?", 1001 + GATE_TIME_LIMIT)),
            ["vhf0: <IGATE,MSG_CNT=0,LOC_CNT=1"]
        );
    }

    #[test]
    fn the_ports_aprs_is_configured_for_are_named() {
        let station = |ports: &[&str]| AprsConfig {
            id: "N7LEM-9".into(),
            ports: ports.iter().copied().map(port).collect(),
            ..AprsConfig::default()
        };
        let offered =
            |names: &[&str]| -> Vec<urf::port::Name> { names.iter().copied().map(port).collect() };
        let ports = |igate: &Igate| igate.config().ports.clone();

        let igate = Igate::for_service(&station(&["vhf1"]), &offered(&["vhf0", "vhf1"]));
        assert_eq!(ports(&igate), ["vhf1"]);

        let igate = Igate::for_service(&station(&[]), &offered(&["vhf0", "vhf1"]));
        assert_eq!(ports(&igate), ["vhf0", "vhf1"], "naming no port is every port packetd offers");

        let igate = Igate::for_service(&station(&["70cm"]), &offered(&["vhf0"]));
        assert_eq!(
            ports(&igate),
            ["70cm"],
            "packetd is the one that refuses a port it does not offer"
        );
    }

    #[test]
    fn a_frame_heard_through_an_alias_is_not_sent_again_by_aprsd() {
        let station =
            AprsConfig { id: "N7LEM-9".into(), ports: vec![port("vhf")], ..AprsConfig::default() };
        let mut igate = Igate::for_service(&station, &[]);
        let info = b"!4200.00N/07200.00W#";
        for (from, via) in [("W1AW", "WIDE2-2"), ("W2XX", "WIDE1-1"), ("W3XX", "N7LEM-9")] {
            let sent: Vec<urf::port::Name> = igate
                .process_rf_frame(
                    from,
                    "APRS",
                    &Path(vec![Hop { call: via.into(), repeated: false }]),
                    info,
                    &port("vhf"),
                    1000,
                )
                .into_iter()
                .filter_map(|a| match a {
                    Action::TransmitRf { port, .. } => Some(port),
                    _ => None,
                })
                .collect();
            assert_eq!(sent, Vec::<urf::port::Name>::new(), "{via}");
        }
    }

    const T: u64 = 1_800_000_000;

    fn with_an_object(rx_only: bool) -> Igate {
        Igate::for_service(
            &AprsConfig {
                id: "N7LEM-9".into(),
                ports: vec![port("vhf")],
                rx_only,
                objects: vec![crate::config::AprsObject {
                    name: crate::types::ObjectName::parse("LEMFEST").unwrap(),
                    position: Position::new(47.6, -122.3),
                    symbol: Symbol::try_from(*b"/E").unwrap(),
                    comment: "Hamfest".into(),
                    interval: Duration::from_secs(600),
                }],
                ..AprsConfig::default()
            },
            &[],
        )
    }

    fn said(actions: Vec<Action>) -> Vec<String> {
        actions
            .into_iter()
            .map(|action| match action {
                Action::TransmitRf { port, info, .. } => {
                    format!("{port}: {}", String::from_utf8(info).unwrap())
                }
                Action::SendToIs { line } => format!("is: {}", text(&line)),
                other => format!("{other:?}"),
            })
            .collect()
    }

    fn paths(actions: Vec<Action>) -> Vec<Vec<String>> {
        actions
            .into_iter()
            .filter_map(|action| match action {
                Action::TransmitRf { via, .. } => Some(via.iter().map(Id::to_string).collect()),
                _ => None,
            })
            .collect()
    }

    fn with_paths() -> Igate {
        configured(
            r#"id "N7LEM-9"
            ports "vhf"
            position 47.6 -122.3
            beacon { path "WIDE1-1" "WIDE2-2" }
            igate { address tcp "127.0.0.1" 14580; path "WIDE2-1" }"#,
        )
    }

    #[test]
    fn a_message_is_transmitted_through_the_beacons_path() {
        let mut igate = with_paths();
        igate.queue_message("W1AW", message(b"hello"), T).unwrap();
        assert_eq!(paths(igate.tick(T)), [["WIDE1-1", "WIDE2-2"]]);
    }

    #[test]
    fn a_packet_gated_to_rf_is_transmitted_through_the_igates_path() {
        let mut igate = with_paths();
        let here = b"!4200.00N/07200.00W#";
        igate.process_rf_frame("W1AW", "APRS", &Path::default(), here, &port("vhf"), T);
        let gated = igate.process_is_packet(b"W2XX>APRS,TCPIP*::W1AW     :Hello{123", T + 1);
        assert_eq!(paths(gated), [["WIDE2-1"]]);
    }

    #[test]
    fn a_station_with_no_path_transmits_direct() {
        let mut igate = with_an_object(false);
        assert_eq!(paths(igate.tick(T)), [Vec::<String>::new()]);
    }

    fn heard(igate: &mut Igate, info: &str) -> Vec<String> {
        said(igate.process_rf_frame(
            "W1AW",
            "APRS",
            &Path::default(),
            info.as_bytes(),
            &port("vhf"),
            T,
        ))
    }

    #[test]
    fn an_ack_or_rej_addressed_to_another_station_leaves_our_message_pending() {
        let mut igate = with_an_object(false);
        assert_eq!(igate.queue_message("W1AW", message(b"hello"), T), Ok("1".to_owned()));
        for answer in [":W2XX     :ack1", ":W2XX     :rej1"] {
            assert_eq!(heard(&mut igate, answer), [format!("is: W1AW>APRS,qAR,N7LEM-9:{answer}")]);
        }
        assert_eq!(igate.messages.pending_count(), 1);
        heard(&mut igate, ":N7LEM-9  :rej1");
        assert_eq!(igate.messages.pending_count(), 0);
    }

    #[test]
    fn a_reply_ack_acknowledges_our_message_and_is_acknowledged() {
        let mut igate = with_an_object(false);
        assert_eq!(igate.queue_message("W1AW", message(b"hello"), T), Ok("1".to_owned()));
        assert_eq!(
            heard(&mut igate, ":N7LEM-9  :hello yourself{7}1"),
            [
                "vhf: :W1AW     :ack7}1",
                r#"MessageDelivered { msg_no: "1" }"#,
                "is: W1AW>APRS,qAR,N7LEM-9::N7LEM-9  :hello yourself{7}1",
            ]
        );
        assert_eq!(igate.messages.pending_count(), 0);
    }

    #[test]
    fn a_message_with_a_brace_in_its_text_and_no_number_is_not_acknowledged() {
        let mut igate = with_an_object(false);
        assert_eq!(
            heard(&mut igate, ":N7LEM-9  :see {the manual"),
            ["is: W1AW>APRS,qAR,N7LEM-9::N7LEM-9  :see {the manual"]
        );
    }

    #[test]
    fn a_packet_heard_on_rf_ends_at_its_first_carriage_return_or_line_feed() {
        let mut igate = with_an_object(false);
        assert_eq!(
            heard(&mut igate, ":N7LEM-9  :hello{42\r"),
            ["vhf: :W1AW     :ack42", "is: W1AW>APRS,qAR,N7LEM-9::N7LEM-9  :hello{42"]
        );
        assert_eq!(
            heard(&mut igate, ">on the air\r\nKZ2X>APRS,TCPIP*:>forged"),
            ["is: W1AW>APRS,qAR,N7LEM-9:>on the air"]
        );
    }

    fn octets(actions: Vec<Action>) -> Vec<Vec<u8>> {
        actions
            .into_iter()
            .filter_map(|action| match action {
                Action::TransmitRf { info, .. } => Some(info),
                Action::SendToIs { line } => Some(line.to_vec()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_packet_with_an_octet_that_is_not_utf_8_is_gated_octet_for_octet() {
        let mut igate = with_an_object(false);
        let info = b">caf\xE9";
        let gated = igate.process_rf_frame("W1AW", "APRS", &Path::default(), info, &port("vhf"), T);
        assert_eq!(octets(gated), [b"W1AW>APRS,qAR,N7LEM-9:>caf\xE9"]);
        let gated = igate.process_is_packet(b"W2XX>APRS,TCPIP*::W1AW     :caf\xE9{1", T + 1);
        assert_eq!(octets(gated), [b"}W2XX>APRS,TCPIP,N7LEM-9*::W1AW     :caf\xE9{1"]);
    }

    #[test]
    fn a_message_to_us_from_aprs_is_is_acknowledged_there_once() {
        let mut igate = with_an_object(false);
        let message = b"W2XX>APRS,TCPIP*,qAC,T2TEST::N7LEM-9  :hello{42";
        assert_eq!(
            said(igate.process_is_packet(message, T)),
            ["is: N7LEM-9>APBPQR,TCPIP*::W2XX     :ack42"]
        );
        assert_eq!(said(igate.process_is_packet(message, T + 1)), Vec::<String>::new());
    }

    fn relayed(igate: &mut Igate, relay: &str, packet: &str) -> Vec<String> {
        let info = format!("}}{packet}");
        let path = Path::default();
        said(igate.process_rf_frame(relay, "APRS", &path, info.as_bytes(), &port("vhf"), T))
    }

    #[test]
    fn a_message_to_us_that_another_igate_relays_is_acknowledged_to_its_author_once() {
        let mut igate = with_an_object(false);
        let message = "W2XX>APRS,TCPIP,W1AW*::N7LEM-9  :hello{42";
        assert_eq!(relayed(&mut igate, "W1AW", message), ["vhf: :W2XX     :ack42"]);
        let again = "W2XX>APRS,TCPIP,W3XX*::N7LEM-9  :hello{42";
        assert_eq!(relayed(&mut igate, "W3XX", again), Vec::<String>::new());
        assert_eq!(
            said(igate.process_is_packet(b"W2XX>APRS,TCPIP*::N7LEM-9  :hello{42", T)),
            Vec::<String>::new()
        );
    }

    #[test]
    fn an_ack_that_another_igate_relays_delivers_our_message() {
        let mut igate = with_an_object(false);
        assert_eq!(igate.queue_message("W2XX", message(b"hello"), T), Ok("1".to_owned()));
        let ack = |addressee: &str| format!("W2XX>APRS,TCPIP,W1AW*::{addressee:<9}:ack1");
        assert_eq!(relayed(&mut igate, "W1AW", &ack("W3XX")), Vec::<String>::new());
        assert_eq!(
            relayed(&mut igate, "W1AW", &ack("N7LEM-9")),
            [r#"MessageDelivered { msg_no: "1" }"#]
        );
        assert_eq!(igate.messages.pending_count(), 0);
    }

    #[test]
    fn an_ack_from_aprs_is_delivers_our_message() {
        let mut igate = with_an_object(false);
        assert_eq!(igate.queue_message("W2XX", message(b"hello"), T), Ok("1".to_owned()));
        assert_eq!(
            said(igate.process_is_packet(b"W2XX>APRS,TCPIP*::N7LEM-9  :ack1", T)),
            [r#"MessageDelivered { msg_no: "1" }"#]
        );
        assert_eq!(igate.messages.pending_count(), 0);
    }

    #[test]
    fn a_receive_only_station_acknowledges_no_message() {
        let mut igate = with_an_object(true);
        assert_eq!(
            heard(&mut igate, ":N7LEM-9  :hello{42"),
            ["is: W1AW>APRS,qAO,N7LEM-9::N7LEM-9  :hello{42"]
        );
        assert_eq!(
            said(igate.process_is_packet(b"W2XX>APRS,TCPIP*::N7LEM-9  :hello{42", T)),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_receive_only_station_queues_no_message() {
        let mut igate = with_an_object(true);
        assert_eq!(igate.queue_message("W1AW", message(b"hello"), T), Err(ReceiveOnly));
        assert_eq!(said(igate.tick(T)), Vec::<String>::new());
        assert_eq!(igate.messages.pending_count(), 0);
    }

    #[test]
    fn a_configured_object_is_beaconed_from_the_first_tick_every_interval() {
        let mut igate = with_an_object(false);
        assert_eq!(
            said(igate.tick(T)),
            [
                "is: N7LEM-9>APBPQR,TCPIP*:;LEMFEST  *150800z4736.00N/12218.00WEHamfest",
                "vhf: ;LEMFEST  *150800z4736.00N/12218.00WEHamfest",
            ]
        );
        assert_eq!(said(igate.tick(T + 599)), Vec::<String>::new());
        assert_eq!(
            said(igate.tick(T + 600)),
            [
                "is: N7LEM-9>APBPQR,TCPIP*:;LEMFEST  *150810z4736.00N/12218.00WEHamfest",
                "vhf: ;LEMFEST  *150810z4736.00N/12218.00WEHamfest",
            ]
        );
    }

    #[test]
    fn a_killed_object_is_sent_once_as_killed_and_beaconed_no_more() {
        let mut igate = with_an_object(false);
        igate.tick(T);
        assert_eq!(
            igate.kill_object("LEMFEST", T + 60).map(said),
            Some(vec![
                "is: N7LEM-9>APBPQR,TCPIP*:;LEMFEST  _150801z4736.00N/12218.00WEHamfest".to_owned(),
                "vhf: ;LEMFEST  _150801z4736.00N/12218.00WEHamfest".to_owned(),
            ])
        );
        assert_eq!(said(igate.tick(T + 600)), Vec::<String>::new());
        assert_eq!(igate.kill_object("LEMFEST", T + 601).map(said), None, "killed already");
        assert_eq!(igate.kill_object("NOSUCH", T + 601).map(said), None);
    }

    #[test]
    fn a_receive_only_station_sends_no_object() {
        let mut igate = with_an_object(true);
        assert_eq!(said(igate.tick(T)), Vec::<String>::new());
        assert_eq!(igate.kill_object("LEMFEST", T + 1).map(said), Some(vec![]));
    }

    fn weather_station(position: Option<Position>, rx_only: bool) -> Igate {
        Igate::for_service(
            &AprsConfig {
                id: "N7LEM-9".into(),
                ports: vec![port("vhf")],
                rx_only,
                position,
                weather: Some(crate::config::AprsWeather {
                    address: urf::dial::Address::Unix("/run/weather.sock".into()),
                    interval: Duration::from_secs(600),
                }),
                ..AprsConfig::default()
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
    fn the_igate_asks_for_the_weather_every_interval() {
        let mut igate = weather_station(Some(Position::new(47.6, -122.3)), false);
        assert_eq!(said(igate.tick(T)), Vec::<String>::new());
        assert_eq!(said(igate.tick(T + 599)), Vec::<String>::new());
        assert_eq!(said(igate.tick(T + 600)), ["AskWeather(Beacon)"]);
        assert_eq!(said(igate.tick(T + 601)), Vec::<String>::new());
        assert_eq!(said(igate.tick(T + 1200)), ["AskWeather(Beacon)"]);
    }

    #[test]
    fn a_weather_query_asks_for_the_weather_and_none_without_a_server() {
        let mut igate = weather_station(None, false);
        assert_eq!(
            said(igate.process_rf_frame(
                "W1AW",
                "APRS",
                &Path::default(),
                b"?WX?",
                &port("vhf"),
                T
            )),
            ["AskWeather(Query)"]
        );
        let mut igate = Igate::for_service(
            &AprsConfig {
                id: "N7LEM-9".into(),
                ports: vec![port("vhf")],
                position: Some(Position::new(47.6, -122.3)),
                ..AprsConfig::default()
            },
            &[],
        );
        assert_eq!(
            said(igate.process_rf_frame(
                "W1AW",
                "APRS",
                &Path::default(),
                b"?WX?",
                &port("vhf"),
                T
            )),
            Vec::<String>::new()
        );
        assert_eq!(said(igate.tick(T + 7200)), Vec::<String>::new());
    }

    #[test]
    fn a_weather_report_is_beaconed_at_the_stations_position() {
        let igate = weather_station(Some(Position::new(47.6, -122.3)), false);
        assert_eq!(
            said(igate.weather(&a_report(), WeatherFor::Beacon, T)),
            [
                "is: N7LEM-9>APBPQR,TCPIP*:!4736.00N/12218.00W_180/005g...t072",
                "vhf: !4736.00N/12218.00W_180/005g...t072",
            ]
        );
        assert_eq!(
            said(igate.weather(&a_report(), WeatherFor::Query, T)),
            ["vhf: !4736.00N/12218.00W_180/005g...t072"],
            "an answer to ?WX? goes out on the air alone"
        );
    }

    #[test]
    fn a_station_with_no_position_beacons_positionless_weather() {
        let igate = weather_station(None, false);
        assert_eq!(
            said(igate.weather(&a_report(), WeatherFor::Beacon, T)),
            [
                "is: N7LEM-9>APBPQR,TCPIP*:_01150800c180s005g...t072",
                "vhf: _01150800c180s005g...t072"
            ]
        );
        let igate = weather_station(None, true);
        assert_eq!(said(igate.weather(&a_report(), WeatherFor::Beacon, T)), Vec::<String>::new());
    }

    fn configured(aprs: &str) -> Igate {
        let daemon = crate::config::Daemon::parse(&format!(
            "daemon {{ address unix \"/run/packetd/client.sock\" }}\n\
             serve {{ address unix \"/run/aprsd/aprs.sock\" }}\n\
             aprs {{\n{aprs}\n}}\n"
        ))
        .unwrap();
        Igate::for_service(&daemon.aprs, &[])
    }

    fn mobile() -> Igate {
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
        let mut igate = mobile();
        for now in [T, T + 1, T + 1800] {
            assert_eq!(said(igate.tick(now)), Vec::<String>::new());
        }
        igate.fix(at(STOPPED));
        assert_eq!(
            said(igate.tick(T + 1801)),
            ["is: N7LEM-9>APBPQR,TCPIP*:!4736.00N/12218.00W>", "vhf: !4736.00N/12218.00W>"]
        );
    }

    #[test]
    fn a_stopped_station_beacons_at_the_slow_rate() {
        let mut igate = mobile();
        igate.fix(at(STOPPED));
        assert_eq!(said(igate.tick(T)).len(), 2);
        assert_eq!(said(igate.tick(T + 1799)), Vec::<String>::new());
        assert_eq!(said(igate.tick(T + 1800)).len(), 2);
    }

    #[test]
    fn a_fast_station_beacons_its_course_and_speed_at_the_fast_rate() {
        let mut igate = mobile();
        igate.fix(at(EAST_AT_70));
        assert_eq!(
            said(igate.tick(T)),
            [
                "is: N7LEM-9>APBPQR,TCPIP*:!4736.00N/12218.00W>090/070",
                "vhf: !4736.00N/12218.00W>090/070"
            ]
        );
        assert_eq!(said(igate.tick(T + 59)), Vec::<String>::new());
        assert_eq!(said(igate.tick(T + 60)).len(), 2);
    }

    #[test]
    fn a_turn_beacons_once_the_turn_time_has_passed() {
        let mut igate = mobile();
        igate.fix(at(EAST_AT_70));
        igate.tick(T);
        igate.fix(at(SOUTH_AT_30));
        assert_eq!(said(igate.tick(T + 14)), Vec::<String>::new());
        assert_eq!(
            said(igate.tick(T + 15)),
            [
                "is: N7LEM-9>APBPQR,TCPIP*:!4736.00N/12218.00W>180/030",
                "vhf: !4736.00N/12218.00W>180/030"
            ]
        );
        assert_eq!(said(igate.tick(T + 16)), Vec::<String>::new(), "a turn is turned once");
    }

    #[test]
    fn a_fixed_station_beacons_its_position_every_interval() {
        let mut igate = configured(
            r#"id "N7LEM-9"
            ports "vhf"
            position 47.6 -122.3
            beacon { interval "10m"; path; phg "5130" }"#,
        );
        igate.fix(at(EAST_AT_70));
        assert_eq!(said(igate.tick(T)), Vec::<String>::new());
        assert_eq!(
            said(igate.tick(T + 600)),
            [
                "is: N7LEM-9>APBPQR,TCPIP*:!4736.00N/12218.00W#PHG5130",
                "vhf: !4736.00N/12218.00W#PHG5130"
            ],
            "a fix without a GPS feed configured moves nothing"
        );
    }

    #[test]
    fn test_msg_gate_count_increments() {
        let config = test_config();
        let mut igate = Igate::new(config);
        assert_eq!(igate.msg_gate_count, 0);
        // Hear W1AW on RF so it's in station DB
        igate.process_rf_frame(
            "W1AW",
            "APRS",
            &Path::default(),
            b"!4200.00N/07200.00W#",
            &port("vhf0"),
            1000,
        );
        // Gate a message from IS addressed to W1AW
        igate.process_is_packet(b"W2XX>APRS,TCPIP*::W1AW     :Hello{123", 1001);
        assert_eq!(igate.msg_gate_count, 1);
    }
}

#[cfg(test)]
mod properties;
