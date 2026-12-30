// SPDX-License-Identifier: ISC

use std::sync::Arc;

use bytes::Bytes;
use stationd_session::session::{ShuttingDown, internet_terminal};
use stationd_session::tty::{Attachment, Terminal, attach};
use tokio_util::sync::CancellationToken;
use urf::circuit::Circuit;
use urf::station;
use urf::time::Clock;
use urf::transport::Protocol;
use urf_term::{LINE_TOO_LONG, Tty, TtyWriter, Typed};

mod slots;
pub mod socket;

use slots::{Answered, Slot, Slots, Unanswered};

#[derive(Debug, Clone, Copy)]
pub struct Call {
    pub caller: station::Id,
    pub protocol: Protocol,
}

struct Texts {
    welcome: String,
    busy: String,
    away: String,
}

#[derive(Clone)]
pub struct Port {
    slots: Slots,
    texts: Arc<Texts>,
    clock: Clock,
}

async fn send(writer: &TtyWriter, text: impl Into<Bytes>) {
    let _ = writer.write_text(text.into()).await;
    let _ = writer.ask_to_flush().await;
}

async fn say(writer: &TtyWriter, text: &str) {
    send(writer, format!("{text}\n")).await;
}

async fn hang_up(attached: &Attachment, text: &str) {
    say(&attached.writer, text).await;
    let _ = attached.writer.flush().await;
    attached.sender.disconnect();
}

async fn next_line(tty: &mut Tty) -> Option<Bytes> {
    loop {
        match tty.read_line().await.ok()? {
            Typed::Line(line) => return Some(line),
            Typed::TooLong => {
                let _ = tty.send(LINE_TOO_LONG).await;
            }
        }
    }
}

struct HungUp;

async fn unless_hung_up(
    hung_up: &CancellationToken,
    write: impl Future<Output = ()>,
) -> Result<(), HungUp> {
    tokio::select! {
        biased;
        () = write => Ok(()),
        () = hung_up.cancelled() => Err(HungUp),
    }
}

async fn relay(line: Bytes, to: &TtyWriter) {
    send(to, [&line[..], b"\n"].concat()).await;
}

pub(crate) struct Operator {
    slots: Slots,
    slot: Slot,
    attached: Attachment,
}

impl Operator {
    pub(crate) async fn operate(self) {
        let Self { slots, slot, attached } = self;
        let Attachment { reader, writer, sender, hung_up, .. } = attached;
        let mut tty = Tty::new(reader, writer);
        while let Some(line) = next_line(&mut tty).await {
            let Some(caller) = slots.typed(slot).await else { continue };
            if unless_hung_up(&hung_up, relay(line, &caller)).await.is_err() {
                break;
            }
        }
        slots.close(slot).await;
        sender.disconnect();
    }
}

impl Port {
    pub fn new(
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

    pub async fn answer(&self, call: Call, terminal: Terminal, circuit: Circuit) {
        let attached = attach(circuit, terminal);
        match self.slots.answer(attached.writer.clone()).await {
            Ok(answered) => self.talk(call, attached, answered).await,
            Err(Unanswered::Busy) => hang_up(&attached, &self.texts.busy).await,
            Err(Unanswered::Away) => hang_up(&attached, &self.texts.away).await,
            Err(Unanswered::ShuttingDown) => hang_up(&attached, &ShuttingDown.to_string()).await,
        }
    }

    pub async fn tell(&self, line: &str) -> usize {
        let conversations = self.slots.conversations().await;
        let told = conversations.len();
        for end in conversations.into_iter().flatten() {
            let line = line.to_owned();
            tokio::spawn(async move { send(&end, line).await });
        }
        told
    }

    pub async fn take_no_more(&self) -> usize {
        self.slots.take_no_more().await
    }

    pub async fn last_is_over(&self) {
        self.slots.last_is_over().await;
    }

    async fn talk(&self, call: Call, attached: Attachment, answered: Answered) {
        let Answered { slot, to_operator, left } = answered;
        let Attachment { reader, writer, sender, hung_up, .. } = attached;
        say(&writer, &self.texts.welcome).await;
        let at = urf::time::utc(self.clock.now(), "%Y-%m-%d %H:%MZ");
        let notice =
            format!("\x07*** TTY-Link call from {} by {} at {at}", call.caller, call.protocol);
        let disconnected = format!("*** {} disconnected", call.caller);
        let conversation = async {
            if unless_hung_up(&hung_up, say(&to_operator, &notice)).await.is_err() {
                return format!("{notice}\n{disconnected}");
            }
            let mut tty = Tty::new(reader, writer.clone());
            while let Some(line) = next_line(&mut tty).await {
                if unless_hung_up(&hung_up, relay(line, &to_operator)).await.is_err() {
                    break;
                }
            }
            disconnected
        };
        let last_words = tokio::select! {
            last_words = conversation => last_words,
            () = left.cancelled() => {
                say(&writer, "*** The operator has left.").await;
                let _ = writer.flush().await;
                sender.disconnect();
                return;
            }
        };
        sender.disconnect();
        tokio::join!(biased; say(&to_operator, &last_words), self.slots.done(slot));
    }
}

#[cfg(test)]
pub(crate) mod tests;
