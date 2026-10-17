// SPDX-License-Identifier: ISC

use urf::kdl::schema::{SERVICE_ADDRESS, Section, Type, key};

static DAEMON: Section = Section { keys: &[key("address", Type::Addresses(&SERVICE_ADDRESS))] };

static TNC_EMU_PORT: Section = Section {
    keys: &[
        key("enabled", Type::Value),
        key("pty_path", Type::Value),
        key("streams", Type::Value),
        key("id", Type::Value),
        key("port", Type::Value),
        key("mode", Type::Value),
    ],
};

static CONFIG: Section = Section {
    keys: &[key("daemon", Type::Block(&DAEMON)), key("tnc_emu_port", Type::Blocks(&TNC_EMU_PORT))],
};

pub(super) fn audited(input: &str) -> Result<kdl::KdlDocument, urf::kdl::Error> {
    urf::kdl::audited(input, &CONFIG)
}
