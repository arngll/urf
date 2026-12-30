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
        key("max-links", Type::Value),
        key("n2-restarts-on-progress", Type::Value),
        key("disconnect-within", Type::Value),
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
        key("broadcast-interval", Type::Value),
    ],
};

static PORT_FLEXNET: Section = Section { keys: &[key("find-neighbors", Type::Value)] };

static ARNGLL_SECURITY: Section = Section {
    keys: &[
        key("mic", Type::Value),
        key("counter-file", Type::Value),
        with("key", Type::Values, named(&["peer", "index"])),
        key("send-index", Type::Value),
    ],
};

static ARNGLL: Section = Section {
    keys: &[
        key("ack-timeout", Type::Value),
        key("retries", Type::Value),
        key("beacon-interval", Type::Value),
        key("protocol", Type::Value),
        key("network-name", Type::Value),
        key("netid", Type::Value),
        key("security", Type::Block(&ARNGLL_SECURITY)),
    ],
};

static DAMA_SLAVE: Section = Section { keys: &[key("master-silence", Type::Value)] };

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
        key("xid-retries", Type::Value),
        key("max-frame-size", Type::Value),
        with("paclen", Type::Value, some_values()),
        key("window-size", Type::Value),
        with("kill-timeout", Type::Value, ANY_VALUES),
        key("frame-lifetime", Type::Value),
        key("compression", Type::Value),
        key("dama-slave", Type::Block(&DAMA_SLAVE)),
        key("switch", Type::Value),
        with("bind", Type::Value, some_values()),
        key("digipeat", Type::Value),
        with("digipeat-trace", Type::Values, named(&["hops"])),
        with("digipeat-flood", Type::Values, named(&["hops"])),
        key("digipeat-preempt", Type::Value),
        with("netrom", Type::ValueOrBlock(&PORT_NETROM), values(0)),
        with("flexnet", Type::ValueOrBlock(&PORT_FLEXNET), values(0)),
        with("arngll", Type::ValueOrBlock(&ARNGLL), values(0)),
        key("options", Type::Table(values(0))),
    ],
};

static SWITCH: Section =
    Section { keys: &[key("spanning-tree", Type::Value), key("priority", Type::Value)] };

static INP3: Section = Section {
    keys: &[
        key("max-hops", Type::Value),
        key("max-rtt", Type::Value),
        key("rtt-interval", Type::Value),
        key("rtt-timeout", Type::Value),
        key("rtt-retries", Type::Value),
        key("negative-delay", Type::Value),
        key("positive-delay", Type::Value),
        key("rif-interval", Type::Value),
    ],
};

static NETROM: Section = Section {
    keys: &[
        key("quality", Type::Value),
        key("broadcast-interval", Type::Value),
        key("ttl", Type::Value),
        key("min-quality", Type::Value),
        key("max-destinations", Type::Value),
        key("obsolescence-init", Type::Value),
        key("window-size", Type::Value),
        key("paclen", Type::Value),
        key("n2", Type::Value),
        key("ack-delay", Type::Value),
        with("inp3", Type::ValueOrBlock(&INP3), values(0)),
    ],
};

static ROSE: Section = Section {
    keys: &[
        key("t1", Type::Value),
        key("t2", Type::Value),
        key("t3", Type::Value),
        key("hold-back", Type::Value),
        key("idle", Type::Value),
        key("window", Type::Value),
        key("paclen", Type::Value),
        key("out-of-order", Type::Value),
        key("user-access", Type::Value),
        key("user-port", Type::Value),
        key("user-link-resets", Type::Value),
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
