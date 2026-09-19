// SPDX-License-Identifier: MIT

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

use crate::listener::Incoming;
use crate::port;
use crate::session::{self, Attachment, Closed, Received, Request};
use crate::switch::{self, LinkKey};

/// Serve a call to one of this station's own addresses.
///
/// Returns the caller's end of it.  The call is offered to whoever
/// listens for `key.1`, the address dialled; when nobody does, the
/// session is told [`Closed::NoRoute`] and no thread is left behind.
pub(crate) fn serve(switch: &switch::Handle, key: LinkKey) -> session::Session {
    let (ours, caller) = session::attach();
    hand_over(switch, ours, key.1, |session| Incoming::Link {
        key,
        port: port::LOCAL,
        session,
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
pub(crate) fn hand_over(
    switch: &switch::Handle,
    ours: Attachment,
    dialled: impl std::fmt::Display,
    call: impl FnOnce(session::Session) -> Incoming,
) {
    let named = dialled.to_string();
    let (theirs, callee) = session::attach();
    if switch.listeners().offer(call(callee)).is_err() {
        info!(dialled = %named, "nobody answers there");
        ours.send_closed(Closed::NoRoute);
        return;
    }
    std::thread::Builder::new()
        .name(format!("loopback {named}"))
        .spawn(move || join(ours, theirs, named))
        .expect("a thread for the loopback");
}

/// Pass what each end writes to the other until one of them goes.
fn join(a: Attachment, b: Attachment, dialled: String) {
    if !(tell(&a, Received::Connected) && tell(&b, Received::Connected)) {
        return;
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
        Ok(Request::Data { pid, data }) => {
            if tell(to, Received::Data { pid, data }) {
                Carried::On
            } else {
                Carried::Done(Closed::Normal)
            }
        }
        Ok(Request::Disconnect) => Carried::Done(Closed::Normal),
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
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use bytes::Bytes;
    use protocol::ax25::Pid;
    use protocol::station;

    use super::*;
    use crate::listener::{Address, Kind, Ports};

    fn id(call: &str) -> station::Id {
        station::Id::try_from(call).expect("a callsign")
    }

    /// Wait for the next thing a session is told, off the runtime.
    fn next(session: &mut session::Session) -> Received {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(received) = session.try_recv() {
                return received;
            }
            assert!(Instant::now() < deadline, "the loopback said nothing");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A switch with no ports at all: a loopback needs none.
    fn switchboard() -> switch::Handle {
        let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
        switch::Handle::new(Arc::new(BTreeMap::new()), id("NJ7P"), mgmt_tx)
    }

    #[test]
    fn what_each_end_writes_reaches_the_other() {
        let switch = switchboard();
        let (_listener, calls) = switch.listeners().register(
            Kind::Ax25,
            Address::Station(id("NJ7P-1")),
            Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        let mut caller = serve(&switch, (id("NJ7P"), id("NJ7P-1")));
        let Incoming::Link {
            session: mut callee,
            ..
        } = calls.try_take().expect("the call is offered")
        else {
            panic!("a loopback call is a Link");
        };

        assert_eq!(next(&mut caller), Received::Connected);
        assert_eq!(next(&mut callee), Received::Connected);

        caller
            .send(Pid::NoLayer3, Bytes::from_static(b"hello"))
            .unwrap();
        assert_eq!(
            next(&mut callee),
            Received::Data {
                pid: Pid::NoLayer3,
                data: Bytes::from_static(b"hello")
            }
        );

        callee
            .send(Pid::NoLayer3, Bytes::from_static(b"hello yourself"))
            .unwrap();
        assert_eq!(
            next(&mut caller),
            Received::Data {
                pid: Pid::NoLayer3,
                data: Bytes::from_static(b"hello yourself")
            }
        );
    }

    #[test]
    fn one_end_hanging_up_takes_the_other_down() {
        let switch = switchboard();
        let (_listener, calls) = switch.listeners().register(
            Kind::Ax25,
            Address::Station(id("NJ7P-1")),
            Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        let mut caller = serve(&switch, (id("NJ7P"), id("NJ7P-1")));
        let Incoming::Link {
            session: mut callee,
            ..
        } = calls.try_take().expect("the call is offered")
        else {
            panic!("a loopback call is a Link");
        };
        assert_eq!(next(&mut caller), Received::Connected);
        assert_eq!(next(&mut callee), Received::Connected);

        caller.disconnect().unwrap();
        assert_eq!(next(&mut callee), Received::Closed(Closed::Normal));
    }

    #[test]
    fn a_call_nobody_answers_is_refused_rather_than_left_connected() {
        let switch = switchboard();
        let mut caller = serve(&switch, (id("NJ7P"), id("NJ7P-9")));
        assert_eq!(next(&mut caller), Received::Closed(Closed::NoRoute));
    }
}
