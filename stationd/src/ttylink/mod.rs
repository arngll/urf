// SPDX-License-Identifier: ISC

use std::sync::Arc;

use bytes::Bytes;
use stationd_session::session::internet_terminal;
use stationd_session::tty::{Attachment, Terminal, attach};
use urf::circuit::Circuit;
use urf::station;
use urf::time::Clock;
use urf::transport::Protocol;
use urf_term::{LINE_TOO_LONG, Tty, TtyWriter, Typed};

mod slots;
pub(crate) mod socket;

use slots::{Answered, Slot, Slots, Unanswered};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Call {
    pub(crate) caller: station::Id,
    pub(crate) protocol: Protocol,
}

struct Texts {
    welcome: String,
    busy: String,
    away: String,
}

#[derive(Clone)]
pub(crate) struct Port {
    slots: Slots,
    texts: Arc<Texts>,
    clock: Clock,
}

async fn say(writer: &TtyWriter, text: &str) {
    let _ = writer.write_str(&format!("{text}\n")).await;
}

async fn hang_up(attached: &Attachment, text: &str) {
    say(&attached.writer, text).await;
    let _ = attached.writer.flush().await;
    attached.sender.disconnect();
}

async fn relay(line: Bytes, to: &TtyWriter) {
    let _ = to.write_text(Bytes::from([&line[..], b"\n"].concat())).await;
}

pub(crate) struct Operator {
    slots: Slots,
    slot: Slot,
    attached: Attachment,
}

impl Operator {
    pub(crate) async fn operate(self) {
        let Self { slots, slot, attached } = self;
        let Attachment { reader, writer, sender, .. } = attached;
        let mut tty = Tty::new(reader, writer);
        while let Ok(typed) = tty.read_line().await {
            match typed {
                Typed::Line(line) => {
                    if let Some(caller) = slots.typed(slot).await {
                        relay(line, &caller).await;
                    }
                }
                Typed::TooLong => {
                    let _ = tty.send(LINE_TOO_LONG).await;
                }
            }
        }
        slots.close(slot).await;
        sender.disconnect();
    }
}

impl Port {
    pub(crate) fn new(
        config: &urf_config::ttylink::TtyLink,
        station: &station::Id,
        bbs: &station::Id,
        clock: Clock,
    ) -> Self {
        let bbs = bbs.to_string();
        let texts = Texts {
            welcome: format!("Welcome to TTY-Link at {station}"),
            busy: config.operator.busy(&bbs),
            away: config.operator.away(&bbs),
        };
        Self { slots: Slots::spawn(config.operator.slots), texts: Arc::new(texts), clock }
    }

    pub(crate) async fn open(&self, circuit: Circuit) -> Option<Operator> {
        let attached = attach(circuit, internet_terminal(false));
        let Some(slot) = self.slots.open(attached.writer.clone()).await else {
            tokio::spawn(async move {
                hang_up(&attached, "*** Every slot is open already.").await;
            });
            return None;
        };
        Some(Operator { slots: self.slots.clone(), slot, attached })
    }

    pub(crate) async fn answer(&self, call: Call, terminal: Terminal, circuit: Circuit) {
        let attached = attach(circuit, terminal);
        match self.slots.answer(attached.writer.clone()).await {
            Ok(answered) => self.talk(call, attached, answered).await,
            Err(Unanswered::Busy) => hang_up(&attached, &self.texts.busy).await,
            Err(Unanswered::Away) => hang_up(&attached, &self.texts.away).await,
        }
    }

    async fn talk(&self, call: Call, attached: Attachment, answered: Answered) {
        let Answered { slot, to_operator, left } = answered;
        say(&attached.writer, &self.texts.welcome).await;
        let at = urf::time::utc(self.clock.now(), "%Y-%m-%d %H:%MZ");
        let notice =
            format!("\x07*** TTY-Link call from {} by {} at {at}", call.caller, call.protocol);
        say(&to_operator, &notice).await;
        let Attachment { reader, writer, sender, .. } = attached;
        let mut tty = Tty::new(reader, writer.clone());
        loop {
            tokio::select! {
                typed = tty.read_line() => match typed {
                    Ok(Typed::Line(line)) => relay(line, &to_operator).await,
                    Ok(Typed::TooLong) => {
                        let _ = writer.write_str(LINE_TOO_LONG).await;
                    }
                    Err(_) => break,
                },
                () = left.cancelled() => {
                    say(&writer, "*** The operator has left.").await;
                    let _ = writer.flush().await;
                    sender.disconnect();
                    return;
                }
            }
        }
        say(&to_operator, &format!("*** {} disconnected", call.caller)).await;
        self.slots.done(slot).await;
        sender.disconnect();
    }
}

#[cfg(test)]
mod tests;
