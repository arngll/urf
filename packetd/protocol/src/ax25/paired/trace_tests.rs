// SPDX-License-Identifier: ISC

//! One end of a paired run as docs/packetd/formal/ax25_connected.tla
//! sees it, step by step, so that `tools/tla.sh --traces` can ask TLC
//! whether the model admits what the code did.
//!
//! A run records a trace when `AX25_TRACE_DIR` names a directory, for
//! the first `AX25_TRACE_LIMIT` runs of the process (100 unless set).
//! Each end's trace is a file of JSON lines: the first says what the
//! model's constants must be, and each after it what the link looked
//! like after one event, the event named for whoever reads it.  The
//! link's state is the model's: every state that asks for a link is
//! AwaitingConnection, and every state with no link is Disconnected.
//! What the model holds of a link that is up, V(S), V(A), V(R), the
//! read cursor, one past the highest frame held, the window, the two
//! busy conditions, the reject exception and the retry count, is given
//! only while it is up, and an I frame's N(S) with the step it arrived
//! in.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::super::link::{Event, Link};
use super::super::state::{Busy, LinkContext, Rejected};
use urf::ax25::codec::Frame;
use urf_protocol::ax25::ControlField;

/// How many runs of this process have asked to record.
static RUNS: AtomicUsize = AtomicUsize::new(0);

/// Where a run's traces go, and the run's number, when the
/// environment asks for traces and this run is within the limit.
pub(super) fn slot() -> Option<(PathBuf, usize)> {
    let dir = std::env::var_os("AX25_TRACE_DIR")?;
    let limit = std::env::var("AX25_TRACE_LIMIT").ok().and_then(|n| n.parse().ok()).unwrap_or(100);
    let run = RUNS.fetch_add(1, Ordering::Relaxed);
    (run < limit).then(|| (PathBuf::from(dir), run))
}

/// The model's name for the state `link` is in.
fn state(link: &Link) -> &'static str {
    match link {
        Link::Disconnected(_) | Link::Settling(_) | Link::XidAnswered(_) => "Disconnected",
        Link::XidSent(_)
        | Link::SabmSent(_)
        | Link::SabmeSent(_)
        | Link::SabmeTried(_)
        | Link::SabmeRefused(_) => "AwaitingConnection",
        Link::AwaitingRelease(_) => "AwaitingRelease",
        Link::Connected(_) | Link::Negotiating(_) => "Connected",
        Link::TimerRecovery(_) => "TimerRecovery",
    }
}

/// One step: `link` after `event`, as a JSON object; `ns` is the N(S)
/// of the I frame the event was, which says what the peer sent.
pub(super) fn observe(link: &Link, event: &str, ns: Option<u8>) -> String {
    let mut line = format!(r#"{{"e":"{event}","link":"{}""#, state(link));
    if let Some(ns) = ns {
        // Writing to a String cannot fail.
        let _ = write!(line, r#","ns":{ns}"#);
    }
    if let Some(c) = link.connected() {
        let rx = &c.windows.rx;
        // Writing to a String cannot fail.
        let _ = write!(
            line,
            r#","m":{},"vs":{},"va":{},"vr":{},"read":{},"high":{},"ws":{},"rxb":{},"txb":{},"rej":{},"rc":{}"#,
            c.modulus().value(),
            c.vs().value(),
            c.va().value(),
            rx.vr().value(),
            rx.read().value(),
            rx.high().value(),
            rx.capacity(),
            c.flow.contains(Busy::RX),
            c.flow.contains(Busy::TX),
            c.conditions.rejected == Rejected::Rej,
            c.conditions.retry_count,
        );
    }
    line.push('}');
    line
}

/// What the model's constants must be for a trace of the end `ctx`
/// belongs to: N2, and the modulus a link it brings up runs at.
pub(super) fn header(ctx: &LinkContext) -> String {
    format!(r#"{{"n2":{},"modulus":{}}}"#, ctx.params.max_retries, ctx.params.modulus().value())
}

/// An event as a trace names it.
pub(super) fn event(event: &Event) -> String {
    match event {
        Event::FrameReceived(received) => frame(received),
        Event::ConnectRequest => String::from("connect"),
        Event::DisconnectRequest => String::from("disconnect"),
        Event::DataRequest(..) => String::from("data"),
        Event::NoRoute => String::from("no route"),
        Event::T1Expired => String::from("T1"),
        Event::T2Expired => String::from("T2"),
        Event::T3Expired => String::from("T3"),
        Event::LifetimeExpired => String::from("lifetime"),
        Event::Polled => String::from("polled"),
    }
}

/// The N(S) of the I frame `event` delivers, if it delivers one.
pub(super) fn received_ns(event: &Event) -> Option<u8> {
    match event {
        Event::FrameReceived(received) => match received.control() {
            ControlField::I { ns, .. } => Some(ns.value()),
            ControlField::S { .. } | ControlField::U { .. } => None,
        },
        _ => None,
    }
}

/// A frame as a trace names it: its kind and numbers, and P or F.
fn frame(frame: &Frame) -> String {
    let pf = if frame.is_poll() { " P/F" } else { "" };
    match frame.control() {
        ControlField::I { ns, nr, .. } => format!("I {} {}{pf}", ns.value(), nr.value()),
        ControlField::S { kind, nr, .. } => format!("{kind:?} {}{pf}", nr.value()),
        ControlField::U { kind, .. } => format!("{kind:?}{pf}"),
    }
}

/// Write `lines`, `header` first, to `name` in `dir`.
pub(super) fn write(dir: &std::path::Path, name: &str, header: &str, lines: &[String]) {
    let mut text = String::from(header);
    text.push('\n');
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    std::fs::write(dir.join(name), text).expect("a trace is written");
}
