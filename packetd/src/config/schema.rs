// SPDX-License-Identifier: ISC

use urf::kdl::schema::{
    Args, Kind, Positional, SERVICE_ADDRESS, SOCKET_ADDRESS, Section, Type, key, kind, some_values,
    values, with,
};

const ANY_VALUES: Args = Args { positional: Positional::AtLeast(0), properties: &[] };

const fn named(properties: &'static [&'static str]) -> Args {
    Args { positional: Positional::Exactly(1), properties }
}

static NODE: Section = Section {
    keys: &[
        key("telemetry", Type::Value),
        key("max_links", Type::Value),
        key("n2_restarts_on_progress", Type::Value),
        key("missing_frame_limit", Type::Value),
        key("disconnect_within", Type::Value),
        key("remember_link", Type::Value),
    ],
};

static CONTROL: Section = Section { keys: &[key("address", Type::Addresses(&SOCKET_ADDRESS))] };

static CLIENT_ADDRESS: [Kind; 2] = [kind("tcp", 2), kind("unix", 1)];

static CLIENT: Section = Section {
    keys: &[
        key("address", Type::Addresses(&CLIENT_ADDRESS)),
        key("descriptors", Type::Addresses(&SOCKET_ADDRESS)),
    ],
};

static MODEM: Section = Section { keys: &[key("address", Type::Addresses(&SERVICE_ADDRESS))] };

static PORT_NETROM: Section = Section {
    keys: &[
        key("enabled", Type::Value),
        key("quality", Type::Value),
        key("normalize", Type::Value),
        key("broadcast", Type::Value),
        key("broadcast_interval", Type::Value),
    ],
};

static PORT_FLEXNET: Section = Section { keys: &[key("find_neighbors", Type::Value)] };

static ARNGLL_SECURITY: Section = Section {
    keys: &[
        key("mic", Type::Value),
        key("counter_file", Type::Value),
        with("key", Type::Values, named(&["peer", "index"])),
        key("send_index", Type::Value),
    ],
};

static ARNGLL: Section = Section {
    keys: &[
        key("ack_timeout", Type::Value),
        key("retries", Type::Value),
        key("beacon_interval", Type::Value),
        key("protocol", Type::Value),
        key("network_name", Type::Value),
        key("netid", Type::Value),
        key("max_frame_size", Type::Value),
        key("security", Type::Block(&ARNGLL_SECURITY)),
    ],
};

static DAMA_SLAVE: Section = Section { keys: &[key("master_silence", Type::Value)] };

static PORT: Section = Section {
    keys: &[
        key("modem", Type::Value),
        key("channel", Type::Value),
        key("rate", Type::Value),
        with("modulation", Type::Value, some_values()),
        with("framing", Type::Value, some_values()),
        key("t1", Type::Value),
        key("t2", Type::Value),
        key("t3", Type::Value),
        key("n2", Type::Value),
        key("xid_retries", Type::Value),
        key("max_frame_size", Type::Value),
        with("paclen", Type::Value, some_values()),
        key("window_size", Type::Value),
        with("kill_timeout", Type::Value, ANY_VALUES),
        key("frame_lifetime", Type::Value),
        key("compression", Type::Value),
        key("dama_slave", Type::Block(&DAMA_SLAVE)),
        key("switch", Type::Value),
        with("bind", Type::Value, some_values()),
        key("digipeat", Type::Value),
        with("digipeat_trace", Type::Values, named(&["hops"])),
        with("digipeat_flood", Type::Values, named(&["hops"])),
        key("digipeat_preempt", Type::Value),
        with("netrom", Type::ValueOrBlock(&PORT_NETROM), values(0)),
        with("flexnet", Type::ValueOrBlock(&PORT_FLEXNET), values(0)),
        with("arngll", Type::ValueOrBlock(&ARNGLL), values(0)),
        key("options", Type::Table(values(0))),
    ],
};

static SWITCH: Section =
    Section { keys: &[key("spanning_tree", Type::Value), key("priority", Type::Value)] };

static INP3: Section = Section {
    keys: &[
        key("max_hops", Type::Value),
        key("max_rtt", Type::Value),
        key("rtt_interval", Type::Value),
        key("rtt_timeout", Type::Value),
        key("rtt_retries", Type::Value),
        key("negative_delay", Type::Value),
        key("positive_delay", Type::Value),
        key("rif_interval", Type::Value),
    ],
};

static NETROM: Section = Section {
    keys: &[
        key("quality", Type::Value),
        key("broadcast_interval", Type::Value),
        key("ttl", Type::Value),
        key("min_quality", Type::Value),
        key("max_destinations", Type::Value),
        key("obsolescence_init", Type::Value),
        key("window_size", Type::Value),
        key("paclen", Type::Value),
        key("n2", Type::Value),
        key("ack_delay", Type::Value),
        with("inp3", Type::ValueOrBlock(&INP3), values(0)),
    ],
};

static ROSE: Section = Section {
    keys: &[
        key("t1", Type::Value),
        key("t2", Type::Value),
        key("t3", Type::Value),
        key("hold_back", Type::Value),
        key("idle", Type::Value),
        key("window", Type::Value),
        key("paclen", Type::Value),
        key("reset_limit", Type::Value),
        key("out_of_order", Type::Value),
        key("user_access", Type::Value),
        key("user_port", Type::Value),
        key("user_link_resets", Type::Value),
    ],
};

static FLEXNET: Section = Section { keys: &[key("version", Type::Value)] };

static MQTT_ADDRESS: [Kind; 1] = [kind("tcp", 2)];

static MQTT: Section = Section {
    keys: &[
        key("address", Type::Addresses(&MQTT_ADDRESS)),
        key("user", Type::Value),
        key("password", Type::Value),
    ],
};

static CONFIG: Section = Section {
    keys: &[
        key("node", Type::Block(&NODE)),
        key("control", Type::Block(&CONTROL)),
        key("clients", Type::Block(&CLIENT)),
        with("modem", Type::Blocks(&MODEM), values(1)),
        with("port", Type::Blocks(&PORT), values(1)),
        with("switch", Type::Blocks(&SWITCH), values(1)),
        key("netrom", Type::Block(&NETROM)),
        key("rose", Type::Block(&ROSE)),
        key("flexnet", Type::Block(&FLEXNET)),
        key("mqtt", Type::Block(&MQTT)),
        key("peers", Type::Table(values(1))),
    ],
};

pub(super) fn audited(input: &str) -> Result<kdl::KdlDocument, urf::kdl::Error> {
    urf::kdl::audited(input, &CONFIG)
}
