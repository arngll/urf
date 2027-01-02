// SPDX-License-Identifier: ISC

use std::io::{self, Write};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use urf::transport::Called;

use crate::circuit::{Call, Counts, Event, Outgoing};
use crate::destination::far_end;

pub(crate) async fn run(
    mut call: Call,
    called: &Called,
    input: impl AsyncBufRead + Unpin + Send + 'static,
    out: &mut impl Write,
    said: &mut impl Write,
    idle: Option<Duration>,
) -> io::Result<bool> {
    let mut input = Some(input);
    let mut idle = idle.map(|limit| Idle::new(limit, Instant::now()));
    while let Some(event) = call.event().await {
        if let Some(line) = told(called, &event) {
            writeln!(said, "{line}")?;
        }
        match event {
            Event::Connected { .. } => {
                if let Some(input) = input.take() {
                    tokio::spawn(send_lines(input, call.outgoing()));
                }
            }
            Event::Text { octets } => {
                out.write_all(&octets)?;
                out.flush()?;
            }
            Event::Counted { counts } => {
                if let Some(idle) = &mut idle {
                    idle.counted(counts, Instant::now(), &call, said)?;
                }
            }
            Event::Notice { .. } | Event::Through { .. } => {}
            Event::NotConnected { .. } => return Ok(false),
            Event::Ended { normal, .. } => return Ok(normal),
        }
    }
    Ok(false)
}

fn told(called: &Called, event: &Event) -> Option<String> {
    match event {
        Event::Connected { port, over } => {
            Some(format!("connected to {} on {port} over {over}", far_end(called)))
        }
        Event::NotConnected { why } => Some(format!("call failed: {why}")),
        Event::Notice { text } => Some(format!("\n{text}")),
        Event::Through { port } => Some(format!("\nthe call is on {port} now")),
        Event::Ended { why, .. } => Some(format!("\nthe call ended: {why}")),
        Event::Text { .. } | Event::Counted { .. } => None,
    }
}

async fn send_lines(mut input: impl AsyncBufRead + Unpin, outgoing: Outgoing) {
    let mut line = Vec::new();
    while matches!(input.read_until(b'\n', &mut line).await, Ok(read) if read > 0) {
        let text = line.strip_suffix(b"\n").unwrap_or(&line);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        if !outgoing.send([text, b"\r"].concat().into()).await {
            return;
        }
        line.clear();
    }
}

#[derive(Debug)]
struct Idle {
    limit: Duration,
    passed: u64,
    since: Instant,
    ending: bool,
}

impl Idle {
    fn new(limit: Duration, now: Instant) -> Self {
        Self { limit, passed: 0, since: now, ending: false }
    }

    fn is_over(&mut self, counts: Counts, now: Instant) -> bool {
        let passed = counts.sent + counts.received;
        if passed != self.passed {
            (self.passed, self.since) = (passed, now);
        }
        if now.saturating_duration_since(self.since) < self.limit {
            return false;
        }
        self.since = now;
        true
    }

    fn counted(
        &mut self,
        counts: Counts,
        now: Instant,
        call: &Call,
        said: &mut impl Write,
    ) -> io::Result<()> {
        if !self.is_over(counts, now) {
            return Ok(());
        }
        if std::mem::replace(&mut self.ending, true) {
            call.abort();
            return Ok(());
        }
        let outgoing = call.outgoing();
        tokio::spawn(async move { outgoing.disconnect().await });
        writeln!(said, "\nnothing has passed for {}s", self.limit.as_secs())
    }
}

#[cfg(test)]
mod tests;
