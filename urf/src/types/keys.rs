// SPDX-License-Identifier: ISC

//! Slotmap key types for session-server tables.

use slotmap::new_key_type;

new_key_type! {
    /// Key for session table entries (replaces TRANSPORTENTRY pointers).
    pub struct SessionKey;
}
