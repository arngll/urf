// SPDX-License-Identifier: ISC

//! Shared types for event and monitor subsystems.

use serde::Serialize;

/// Direction of an L2 frame: received or transmitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Rx,
    Tx,
}
