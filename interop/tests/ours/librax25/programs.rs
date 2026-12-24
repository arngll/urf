// SPDX-License-Identifier: ISC

use rax25_testkit::program::Sources;

mod addresses;
mod cancelled;
mod chores;
mod files;
mod handlers;
mod headers;
mod install;
mod ioctl;
#[cfg(target_env = "gnu")]
mod long_modes;
mod monitor;
mod negative_lengths;
mod pending_error;
mod ports;
mod socket;
mod stream;
mod tables;
mod two_descriptors;

const SOURCES: Sources = Sources {
    directory: concat!(env!("CARGO_MANIFEST_DIR"), "/src/librax25/c"),
    target_tmpdir: env!("CARGO_TARGET_TMPDIR"),
};
