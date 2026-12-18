// SPDX-License-Identifier: ISC

use urf::kdl::schema::{Args, Positional, SERVICE_ADDRESS, Section, Type, key, values, with};

static DAEMON: Section = Section {
    keys: &[key("address", Type::Addresses(&SERVICE_ADDRESS)), key("telemetry", Type::Value)],
};

static NEIGHBOR: Section = Section {
    keys: &[with("via", Type::Value, Args { positional: Positional::AtLeast(1), properties: &[] })],
};

static AX25: Section = Section {
    keys: &[
        key("port", Type::Value),
        key("id", Type::Value),
        key("mode", Type::Value),
        with(
            "neighbor",
            Type::Entries(&NEIGHBOR),
            Args { positional: Positional::Exactly(1), properties: &["mode"] },
        ),
        with("arp", Type::Values, values(2)),
    ],
};

static NETROM: Section =
    Section { keys: &[key("id", Type::Value), with("host", Type::Values, values(2))] };

static ROSE: Section =
    Section { keys: &[key("address", Type::Value), with("host", Type::Values, values(2))] };

static RELAYED: Section = Section { keys: &[] };

static ARNGLL: Section = Section {
    keys: &[
        key("port", Type::Value),
        key("address", Type::Value),
        key("family", Type::Value),
        key("encapsulation", Type::Value),
        with(
            "neighbor",
            Type::Entries(&RELAYED),
            Args { positional: Positional::Exactly(1), properties: &["relay"] },
        ),
    ],
};

static INTERFACE: Section = Section {
    keys: &[
        key("tap", Type::Value),
        key("ax25", Type::Block(&AX25)),
        key("netrom", Type::Block(&NETROM)),
        key("rose", Type::Block(&ROSE)),
        key("arngll", Type::Block(&ARNGLL)),
    ],
};

static CONFIG: Section = Section {
    keys: &[
        key("daemon", Type::Block(&DAEMON)),
        with("interface", Type::Blocks(&INTERFACE), values(1)),
    ],
};

pub(super) fn audited(input: &str) -> Result<kdl::KdlDocument, urf::kdl::Error> {
    urf::kdl::audited(input, &CONFIG)
}
