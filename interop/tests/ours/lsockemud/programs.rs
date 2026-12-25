// SPDX-License-Identifier: ISC

use rax25_testkit::program::Sources;

mod answers;
mod associations;
mod calls;
mod circuit_ioctl;
mod datagrams;
mod digipeater;
mod lsockemud;
mod monitor;
mod netrom;
mod pending_error;
mod port_loader;
mod ports;
mod proc;
mod rose;
mod rose_defer;
mod routes;

const SOURCES: Sources = Sources {
    directory: concat!(env!("CARGO_MANIFEST_DIR"), "/tests/ours/lsockemud/programs/c"),
    target_tmpdir: env!("CARGO_TARGET_TMPDIR"),
};
