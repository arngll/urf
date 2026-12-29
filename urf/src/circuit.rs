// SPDX-License-Identifier: ISC

use bytes::Bytes;

#[cfg(feature = "circuit")]
mod far_end;
#[cfg(feature = "circuit")]
mod gathering;
#[cfg(feature = "circuit")]
mod output;
#[cfg(feature = "circuit")]
mod queued;
#[cfg(all(feature = "circuit", any(test, feature = "test-util")))]
pub mod testing;
#[cfg(feature = "circuit")]
mod transport;

#[cfg(feature = "circuit")]
pub use far_end::{Input, Sink, Source};
#[cfg(feature = "circuit")]
pub use gathering::Gathering;
#[cfg(feature = "circuit")]
pub use output::{Delivered, Idle, IdleLimit, Output};
#[cfg(feature = "circuit")]
pub use queued::Queued;
#[cfg(feature = "full")]
pub(crate) use transport::Ending;
#[cfg(feature = "circuit")]
pub use transport::{
    Circuit, Error, Outbound, Outgoing, Pumped, Reader, Sender, carry, line, lines, pair, pump,
    pump_resized, relay,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    Data(Bytes),
    Reset(Reset),
    Lost(Loss),
    Closed(Close),
    Terminal(Terminal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminal {
    Binary(bool),
    LocalEcho(bool),
    Size(Size),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reset {
    pub reason: ResetReason,
    pub detail: String,
}

impl std::fmt::Display for Reset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        reason_and_detail(f, &self.reason, &self.detail)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
pub enum ResetReason {
    #[strum(serialize = "by remote")]
    Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
pub enum Loss {
    #[strum(serialize = "decompression failed")]
    Decompression,
    #[strum(serialize = "bound exceeded")]
    BoundExceeded,
    #[strum(serialize = "batch interleaved")]
    Interleaved,
    #[strum(serialize = "reassembly failed")]
    Reassembly,
    #[strum(serialize = "lost")]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Close {
    pub reason: Reason,
    pub detail: String,
}

impl Close {
    pub fn normal() -> Self {
        Self { reason: Reason::Normal, detail: String::new() }
    }
}

impl std::fmt::Display for Close {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        reason_and_detail(f, &self.reason, &self.detail)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
pub enum Reason {
    #[strum(serialize = "by remote")]
    Normal,
    #[strum(serialize = "remote busy")]
    RemoteBusy,
    #[strum(serialize = "timeout")]
    Timeout,
    #[strum(serialize = "link failure")]
    LinkFailure,
    #[strum(serialize = "daemon shutdown")]
    DaemonShutdown,
    #[strum(serialize = "daemon failure")]
    DaemonFailure,
    #[strum(to_string = "cleared, cause {cause} diagnostic {diagnostic}")]
    Cleared { cause: u32, diagnostic: u32, local: bool },
}

fn reason_and_detail(
    f: &mut std::fmt::Formatter<'_>,
    reason: &dyn std::fmt::Display,
    detail: &str,
) -> std::fmt::Result {
    if detail.is_empty() { write!(f, "{reason}") } else { write!(f, "{reason}: {detail}") }
}

pub fn reset_shown(why: impl std::fmt::Display) -> String {
    format!("*** Reset ({why}); text may be missing.")
}

pub fn loss_shown(why: impl std::fmt::Display) -> String {
    format!("*** Text was lost ({why}).")
}

#[cfg(feature = "circuit")]
#[derive(Debug)]
pub enum Sent {
    Data(Bytes),
    Terminal(Terminal),
    Flush(tokio::sync::oneshot::Sender<()>),
    Reset,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_is_shown_one_line_for_a_reset_and_one_for_a_loss() {
        let reset = |detail: &str| Reset { reason: ResetReason::Remote, detail: detail.to_owned() };
        assert_eq!(reset_shown(reset("")), "*** Reset (by remote); text may be missing.");
        assert_eq!(
            reset_shown(reset("cause 5 diagnostic 9")),
            "*** Reset (by remote: cause 5 diagnostic 9); text may be missing."
        );
        assert_eq!(loss_shown(Loss::Reassembly), "*** Text was lost (reassembly failed).");
    }

    #[test]
    fn a_close_reads_as_its_reason_and_what_packetd_added() {
        let bare = Close { reason: Reason::LinkFailure, detail: String::new() };
        assert_eq!(bare.to_string(), "link failure");
        let told = Close { reason: Reason::Timeout, detail: "T1 retries exhausted".to_owned() };
        assert_eq!(told.to_string(), "timeout: T1 retries exhausted");
        assert_eq!(Close::normal().to_string(), "by remote");
        assert_eq!(Reason::RemoteBusy.to_string(), "remote busy");
        assert_eq!(Reason::DaemonShutdown.to_string(), "daemon shutdown");
        assert_eq!(Reason::DaemonFailure.to_string(), "daemon failure");
        let cleared = Reason::Cleared { cause: 9, diagnostic: 0, local: false };
        assert_eq!(cleared.to_string(), "cleared, cause 9 diagnostic 0");
    }

    #[test]
    fn a_reset_reads_as_who_started_the_link_over_and_what_packetd_added() {
        let bare = Reset { reason: ResetReason::Remote, detail: String::new() };
        assert_eq!(bare.to_string(), "by remote");
        let told = Reset { reason: ResetReason::Remote, detail: "SABM while up".to_owned() };
        assert_eq!(told.to_string(), "by remote: SABM while up");
    }
}
