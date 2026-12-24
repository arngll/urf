// SPDX-License-Identifier: ISC

use urf::kdl::schema::{SERVICE_ADDRESS, SOCKET_ADDRESS, Section, Type, key, values, with};

static DAEMON: Section = Section {
    keys: &[
        key("address", Type::Addresses(&SERVICE_ADDRESS)),
        key("control", Type::Addresses(&SOCKET_ADDRESS)),
    ],
};

static AX25: Section = Section { keys: &[key("port", Type::Value), key("id", Type::Value)] };

static NETROM: Section = Section { keys: &[key("id", Type::Value), key("alias", Type::Value)] };

static ROSE: Section = Section { keys: &[key("address", Type::Value)] };

static NEIGHBOR: Section = Section { keys: &[key("options", Type::Table(values(0)))] };

static INTERFACE: Section = Section {
    keys: &[
        key("ax25", Type::Block(&AX25)),
        key("netrom", Type::Block(&NETROM)),
        key("rose", Type::Block(&ROSE)),
    ],
};

static CONFIG: Section = Section {
    keys: &[
        key("daemon", Type::Block(&DAEMON)),
        key("socket", Type::Value),
        with("interface", Type::Blocks(&INTERFACE), values(1)),
        with("user", Type::Values, values(2)),
        with("neighbor", Type::Entries(&NEIGHBOR), values(1)),
    ],
};

pub(super) fn audited(input: &str) -> Result<kdl::KdlDocument, urf::kdl::Error> {
    urf::kdl::audited(input, &CONFIG)
}
