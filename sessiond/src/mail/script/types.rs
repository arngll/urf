// SPDX-License-Identifier: MIT

//! Connect script command types.

use crate::types::config::TimeBand;

/// A parsed connect script command.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ScriptCommand {
    /// Time band restriction — only connect during this window.
    Times(TimeBand),
    /// Connect to a callsign. First occurrence = L4 target; subsequent = sent as text.
    Connect { call: String },
    /// On error, delay and retry from the beginning.
    ElseDelay { seconds: u32 },
    /// Pause for N seconds before continuing.
    Pause { seconds: u32 },
    /// Message type filter for this session.
    MsgType { send_b: bool, send_p: bool, send_t: bool },
    /// Skip waiting for "CONNECTED" response.
    SkipCon,
    /// Skip waiting for the command prompt.
    SkipPrompt,
    /// Use text-mode forwarding instead of FBB binary.
    TextForwarding,
    /// Interlock: only connect if the specified port is free.
    Interlock { port: crate::types::port::Num },
    /// Set idle timeout for this session.
    IdleTime { seconds: u32 },
    /// Remote system needs LF line endings.
    NeedLf,
    /// Raw text to send (anything not recognized as a command).
    Raw { text: String },
}

/// Flags accumulated from script execution.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ScriptFlags {
    pub text_forwarding: bool,
    pub msg_filter: Option<MsgTypeFilter>,
    pub idle_time: Option<u32>,
}

/// Message type filter from MSGTYPE command.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MsgTypeFilter {
    pub send_b: bool,
    pub send_p: bool,
    pub send_t: bool,
}
