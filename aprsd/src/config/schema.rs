// SPDX-License-Identifier: ISC

use urf::kdl::schema::{
    Args, Elsewhere, Kind, Positional, Section, Type, key, kind, some_values, values, with,
};

use super::ConfigError;

static ENGINE_ADDRESS: [Kind; 2] = [kind("unix", 1), kind("url", 1)];

static PEER_ADDRESS: [Kind; 1] = [kind("tcp", 2)];

const ANY_VALUES: Args = Args { positional: Positional::AtLeast(0), properties: &[] };

static DAEMON: Section = Section { keys: &[key("address", Type::Addresses(&ENGINE_ADDRESS))] };

static SERVE: Section = Section { keys: &[key("address", Type::Addresses(&PEER_ADDRESS))] };

static BEACON: Section = Section {
    keys: &[
        key("interval", Type::Value),
        with("path", Type::Value, ANY_VALUES),
        with("symbol", Type::Value, values(2)),
        key("phg", Type::Value),
        key("status", Type::Value),
    ],
};

static IGATE: Section = Section {
    keys: &[
        key("address", Type::Addresses(&PEER_ADDRESS)),
        key("passcode", Type::Value),
        key("filter", Type::Value),
        with("path", Type::Value, ANY_VALUES),
    ],
};

static OBJECT: Section = Section {
    keys: &[
        key("interval", Type::Value),
        with("position", Type::Value, values(2)),
        with("symbol", Type::Value, values(2)),
        key("comment", Type::Value),
    ],
};

static WEATHER: Section = Section {
    keys: &[key("address", Type::Addresses(&ENGINE_ADDRESS)), key("interval", Type::Value)],
};

static GPS: Section = Section {
    keys: &[
        key("address", Type::Addresses(&PEER_ADDRESS)),
        key("fast_rate", Type::Value),
        key("slow_rate", Type::Value),
        key("turn_time", Type::Value),
        key("fast_speed", Type::Value),
        key("slow_speed", Type::Value),
        key("turn_min", Type::Value),
        key("turn_slope", Type::Value),
    ],
};

static APRS: Section = Section {
    keys: &[
        key("id", Type::Value),
        key("dest", Type::Value),
        with("ports", Type::Value, some_values()),
        key("rx_only", Type::Value),
        key("max_stations", Type::Value),
        with("position", Type::Value, values(2)),
        key("beacon", Type::Block(&BEACON)),
        key("igate", Type::Block(&IGATE)),
        with("object", Type::Blocks(&OBJECT), values(1)),
        key("weather", Type::Block(&WEATHER)),
        key("gps", Type::Block(&GPS)),
        key("killed_objects", Type::Value),
    ],
};

static CONFIG: Section = Section {
    keys: &[
        key("daemon", Type::Block(&DAEMON)),
        key("serve", Type::Block(&SERVE)),
        key("aprs", Type::Block(&APRS)),
    ],
};

const DIGIPEAT: Elsewhere = Elsewhere {
    is: |key| key == "digipeat",
    note: "digipeating is packetd's; name the aliases on its port with digipeat-trace and \
           digipeat-flood",
};

pub(super) fn audited(input: &str) -> Result<kdl::KdlDocument, ConfigError> {
    let doc: kdl::KdlDocument =
        input.parse().map_err(|e: kdl::KdlError| ConfigError::Kdl(e.to_string()))?;
    urf::kdl::schema::audit_noting(input, &doc, &CONFIG, DIGIPEAT)?;
    Ok(doc)
}
