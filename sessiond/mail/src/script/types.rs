// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Connect script command types.

/// A parsed connect script command.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptCommand {
    /// Time band restriction — only connect during this window.
    Times { start_hhmm: u16, end_hhmm: u16 },
    /// Connect to a callsign. First occurrence = L4 target; subsequent = sent as text.
    Connect { call: String },
    /// On error, delay and retry from the beginning.
    ElseDelay { seconds: u32 },
    /// Pause for N seconds before continuing.
    Pause { seconds: u32 },
    /// Message type filter for this session.
    MsgType { send_b: bool, send_p: bool, send_t: bool, do_reverse: bool },
    /// Skip waiting for "CONNECTED" response.
    SkipCon,
    /// Skip waiting for the command prompt.
    SkipPrompt,
    /// Use text-mode forwarding instead of FBB binary.
    TextForwarding,
    /// Interlock: only connect if the specified port is free.
    Interlock { port: u16 },
    /// Set idle timeout for this session.
    IdleTime { seconds: u32 },
    /// Remote system needs LF line endings.
    NeedLf,
    /// Raw text to send (anything not recognized as a command).
    Raw { text: String },
}

/// Flags accumulated from script execution.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScriptFlags {
    pub text_forwarding: bool,
    pub need_lf: bool,
    pub skip_prompt: bool,
    pub msg_filter: Option<MsgTypeFilter>,
    pub idle_time: Option<u32>,
}

/// Message type filter from MSGTYPE command.
#[derive(Debug, Clone, PartialEq)]
pub struct MsgTypeFilter {
    pub send_b: bool,
    pub send_p: bool,
    pub send_t: bool,
    pub do_reverse: bool,
}
