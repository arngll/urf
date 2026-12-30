// SPDX-License-Identifier: ISC

use anyhow::{Context, Result};
use kdl::KdlDocument;
use urf::kdl::schema::{Args, Positional, Section, Type, key, some_values, values, with};

static LISTEN: Section =
    Section { keys: &[with("tcp", Type::Values, values(2)), key("unix", Type::Values)] };

static TLS: Section = Section {
    keys: &[key("cert", Type::Value), key("key", Type::Value), key("client_ca", Type::Value)],
};

static SERVER: Section = Section {
    keys: &[
        key("listen", Type::Block(&LISTEN)),
        key("tls", Type::Block(&TLS)),
        key("telemetry", Type::Value),
    ],
};

static AFSK1200: Section = Section {
    keys: &[with(
        "path",
        Type::Values,
        Args {
            positional: Positional::Exactly(0),
            properties: &["pre_emphasis", "dc_block", "agc", "window", "phase_correction"],
        },
    )],
};

static PSK: Section = Section {
    keys: &[
        key("symbol_rate", Type::Value),
        key("rrc_alpha", Type::Value),
        key("fec", Type::Value),
        with("baseband", Type::Value, some_values()),
    ],
};

static MODULATION: Section = Section {
    keys: &[
        with("afsk1200", Type::ValueOrBlock(&AFSK1200), values(0)),
        with("g3ruh9600", Type::Value, values(0)),
        key("qpsk", Type::Block(&PSK)),
        key("oqpsk", Type::Block(&PSK)),
    ],
};

static PTT: Section = Section {
    keys: &[
        with("noop", Type::Value, values(0)),
        key("serial_rts", Type::Value),
        key("serial_dtr", Type::Value),
        with("gpio", Type::Value, values(2)),
    ],
};

static CHANNEL: Section = Section {
    keys: &[
        key("device", Type::Value),
        key("sample_rate", Type::Value),
        key("modulation", Type::Block(&MODULATION)),
        with("framing", Type::Value, some_values()),
        key("il2p_max_fec_bit", Type::Value),
        key("ptt", Type::Block(&PTT)),
        key("dcd_hold", Type::Value),
        key("tx_delay", Type::Value),
        key("tx_tail", Type::Value),
        key("persist", Type::Value),
        key("slot_time", Type::Value),
        key("full_duplex", Type::Value),
    ],
};

static CONFIG: Section = Section {
    keys: &[
        key("server", Type::Block(&SERVER)),
        with("channel", Type::Blocks(&CHANNEL), values(1)),
    ],
};

pub(super) fn audited(input: &str) -> Result<KdlDocument> {
    let doc: KdlDocument = input.parse().context("invalid KDL syntax")?;
    urf::kdl::schema::audit(input, &doc, &CONFIG)?;
    Ok(doc)
}
