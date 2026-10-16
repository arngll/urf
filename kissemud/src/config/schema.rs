// SPDX-License-Identifier: ISC

use urf::kdl::schema::{Kind, Section, Type, key, kind};

use super::Error;

static DAEMON_ADDRESS: [Kind; 2] = [kind("unix", 1), kind("url", 1)];

static DAEMON: Section = Section { keys: &[key("address", Type::Addresses(&DAEMON_ADDRESS))] };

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

pub(super) fn audited(input: &str) -> Result<kdl::KdlDocument, Error> {
    let doc: kdl::KdlDocument =
        input.parse().map_err(|e: kdl::KdlError| Error::Kdl(e.to_string()))?;
    urf::kdl::schema::audit(input, &doc, &CONFIG)?;
    Ok(doc)
}
