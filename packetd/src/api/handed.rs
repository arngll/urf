// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream as Pair;
use std::sync::Arc;

use tokio::net::UnixStream;
use tokio_util::sync::CancellationToken;
use urf::handover::{self, Tied};
use urf::packet::calls::HandedCall;

use super::clients::Registration;
use super::service::Service;
use super::{Number, Refused};

pub(crate) struct Passed {
    pub(crate) registration: Registration,
    pub(crate) call: HandedCall,
}

pub(crate) struct Taker {
    pub(crate) service: Service,
    pub(crate) registration: Registration,
    pub(crate) known_as: Number,
    pub(crate) descriptors: Arc<UnixStream>,
}

impl Taker {
    pub(crate) fn client(&self) -> Number {
        self.registration.number()
    }

    pub(crate) fn ended(&self) -> CancellationToken {
        self.registration.ended()
    }

    pub(crate) fn take(self, call: HandedCall) -> Result<(), Refused> {
        let Self { service, registration, known_as, descriptors } = self;
        let (served, passed) = pair().map_err(|_| Refused::NoRoom)?;
        handover::send(&descriptors, known_as.0, passed.as_fd()).map_err(|why| not_sent(&why))?;
        service.serve_handed(Tied::new(served, Passed { registration, call }));
        Ok(())
    }
}

fn pair() -> io::Result<(UnixStream, Pair)> {
    let (served, passed) = Pair::pair()?;
    Ok((handover::stream(served.into())?, passed))
}

fn not_sent(why: &io::Error) -> Refused {
    if handover::is_full(why) { Refused::NoRoom } else { Refused::NoDescriptorSocket }
}
