// SPDX-License-Identifier: ISC

//! Connect script command types.

use std::time::Duration;

use crate::types::config::TimeBand;
use crate::types::message;

/// A parsed connect script command.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ScriptCommand {
    /// Time band restriction — only connect during this window.
    Times(TimeBand),
    /// Connect to a callsign. First occurrence = L4 target; subsequent = sent as text.
    Connect { call: String },
    /// On error, delay and retry from the beginning.
    ElseDelay { delay: Duration },
    /// Pause for N seconds before continuing.
    Pause { delay: Duration },
    /// Message type filter for this session.
    MsgType(MsgTypeFilter),
    /// Skip waiting for "CONNECTED" response.
    SkipCon,
    /// Skip waiting for the command prompt.
    SkipPrompt,
    /// Use text-mode forwarding instead of FBB binary.
    TextForwarding,
    /// Interlock: only connect if the specified port is free.
    Interlock { port: crate::types::port::Num },
    /// Set idle timeout for this session.
    IdleTime { idle: Duration },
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
    pub idle_time: Option<Duration>,
}

/// Message type filter from MSGTYPE command: the kinds a session sends.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MsgTypeFilter(Vec<message::Type>);

impl MsgTypeFilter {
    /// The kinds whose letters appear in `letters`, in the order the
    /// types are declared.
    pub(crate) fn from_letters(letters: &str) -> Self {
        let letters = letters.to_ascii_uppercase();
        Self(
            [message::Type::Personal, message::Type::Bulletin, message::Type::Traffic]
                .into_iter()
                .filter(|kind| letters.contains(kind.as_char()))
                .collect(),
        )
    }

    pub(crate) fn allows(&self, kind: message::Type) -> bool {
        self.0.contains(&kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filter_is_the_kinds_whose_letters_were_given_in_any_case() {
        let filter = MsgTypeFilter::from_letters("b P");
        assert!(filter.allows(message::Type::Personal));
        assert!(filter.allows(message::Type::Bulletin));
        assert!(!filter.allows(message::Type::Traffic));
        assert_eq!(MsgTypeFilter::from_letters("BPT"), MsgTypeFilter::from_letters("tpb"));
        assert!(!MsgTypeFilter::from_letters("").allows(message::Type::Personal));
    }
}
