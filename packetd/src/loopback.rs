// SPDX-License-Identifier: ISC

//! A call to an address this station answers at, served here.
//!
//! A station reaches itself the way anyone else reaches it: the caller
//! names one of our addresses, and a listener for that address is
//! offered the call.  What makes it a loopback is only that there is no
//! medium in between, so there is nothing to modulate, nothing to
//! contend for, and nothing to retransmit.
//!
//! That is why no AX.25 state machine runs here.  SABM, T1 and the
//! transmit window exist to carry a link across something lossy and
//! shared; between two sessions on one host there is no such thing to
//! cross.  A loopback joins the two ends and passes what each writes to
//! the other.
//!
//! It runs on a thread because [`Attachment::requests`] is a crossbeam
//! channel, which is the same reason a link runs on one.
//!
//! A write waits for the far end to read it: there is no window to
//! leave it in and nothing to send RNR over.  A link goes on serving
//! one direction while it holds the other back; this does not, so an
//! end that stops reading stops the other from writing.  Both ends are
//! separate sessions with room to spare, and an end that never reads
//! has stopped either way.

use tracing::{debug, info};
use urf::types::station;

use crate::listener::{Incoming, Listeners};
use crate::port;
use crate::served::{Decision, Held, Reply};
use crate::session::{self, Attachment, Clear, Closed, Established, Received, Request};

/// Serve a call to one of this station's own addresses.
///
/// Returns the caller's end of it.  The call is offered to whoever
/// listens for `key.1`, the address dialled; when nobody does, the
/// session is told [`Closed::NoRoute`] and no thread is left behind.
pub(crate) fn serve(listeners: &Listeners, key: (station::Id, station::Id)) -> session::Session {
    let (ours, caller) = session::attach();
    hand_over(listeners, ours, key.1, Closed::Normal, |held| Incoming::Held {
        key,
        port: port::LOCAL,
        via: vec![],
        modulus: urf_protocol::ax25::Modulus::Mod128,
        held,
    });
    caller
}

/// Join a caller whose near end we already hold to whoever listens for
/// `dialled`.
///
/// The router holds a circuit's caller end before it knows where the
/// circuit goes, so it hands that end over rather than being given one
/// back.  Nobody listening means the caller is told
/// [`Closed::NoRoute`] and no thread is left behind.
pub(crate) fn hand_over<S: Send + 'static>(
    listeners: &Listeners,
    ours: Attachment,
    dialled: impl std::fmt::Display,
    refused: Closed,
    call: impl FnOnce(Held<S>) -> Incoming,
) {
    let named = dialled.to_string();
    let (decide, decided) = crossbeam_channel::bounded(1);
    let (held, abandoning) = Held::new(move |decision| {
        let _ = decide.send(decision);
    });
    if listeners.offer(call(held)).is_err() {
        info!(dialled = %named, "nobody answers there");
        ours.send_closed(Closed::NoRoute);
        return;
    }
    std::thread::Builder::new()
        .name(format!("loopback {named}"))
        .spawn(move || match ring(&ours, &decided) {
            Rung::Accepted(reply, written) => {
                let (theirs, callee) = session::attach();
                reply.send(Some(callee));
                join(ours, theirs, written, &named);
            }
            Rung::Refused(clear) => ours.send_closed(clear.map_or(refused, Closed::from)),
            Rung::GivenUp(clear) => {
                abandoning.abandon(clear.map_or(Closed::Normal, Closed::from));
                ours.send_closed(Closed::Normal);
            }
        })
        .expect("a thread for the loopback");
}

enum Rung {
    Accepted(Reply, Vec<Request>),
    Refused(Option<Clear>),
    GivenUp(Option<Clear>),
}

fn ring<S>(ours: &Attachment, decided: &crossbeam_channel::Receiver<Decision<S>>) -> Rung {
    let mut written = Vec::new();
    let full = crossbeam_channel::never();
    loop {
        let requests = if written.len() < session::DOWN_CAPACITY { ours.requests() } else { &full };
        crossbeam_channel::select! {
            recv(decided) -> decision => return match decision {
                Ok(Decision::Accept(reply, _)) => Rung::Accepted(reply, written),
                Ok(Decision::Refuse(clear)) => Rung::Refused(clear),
                Err(crossbeam_channel::RecvError) => Rung::Refused(None),
            },
            recv(requests) -> request => match request {
                Ok(request @ Request::Data { .. }) => written.push(request),
                Ok(Request::Disconnect(clear)) => return Rung::GivenUp(clear),
                Err(crossbeam_channel::RecvError) => return Rung::GivenUp(None),
            },
        }
    }
}

/// Pass what each end writes to the other until one of them goes.
fn join(a: Attachment, b: Attachment, written: Vec<Request>, dialled: &str) {
    let up = || Received::Connected(Established::Loopback);
    if !(tell(&a, up()) && tell(&b, up())) {
        return;
    }
    for request in written {
        carry(Ok(request), &b);
    }
    let (why_a, why_b) = loop {
        crossbeam_channel::select! {
            recv(a.requests()) -> request => match carry(request, &b) {
                Carried::On => {}
                Carried::Done(why) => break (Closed::Normal, why),
            },
            recv(b.requests()) -> request => match carry(request, &a) {
                Carried::On => {}
                Carried::Done(why) => break (why, Closed::Normal),
            },
        }
    };
    debug!(%dialled, "the loopback is down");
    a.send_closed(why_a);
    b.send_closed(why_b);
}

/// What became of one end's request.
enum Carried {
    /// Passed on, or nothing that ends the call.
    On,
    /// This end is finished, and the other is told why.
    Done(Closed),
}

/// Pass one request to the far end.
fn carry(request: Result<Request, crossbeam_channel::RecvError>, to: &Attachment) -> Carried {
    match request {
        Ok(Request::Data { pid, data, .. }) => {
            if tell(to, Received::Data { pid, data }) {
                Carried::On
            } else {
                Carried::Done(Closed::Normal)
            }
        }
        Ok(Request::Disconnect(clear)) => Carried::Done(clear.map_or(Closed::Normal, Closed::from)),
        // The session dropped its end without saying goodbye.
        Err(crossbeam_channel::RecvError) => Carried::Done(Closed::Normal),
    }
}

/// Say one thing to a session, waiting for room.  False once it is
/// gone, which is what ends the call.
fn tell(to: &Attachment, what: Received) -> bool {
    to.deliver(what).is_ok()
}

#[cfg(test)]
mod tests;
