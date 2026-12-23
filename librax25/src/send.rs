// SPDX-License-Identifier: ISC

use libc::{c_int, c_void, iovec, socklen_t};

use crate::errno::Errno;
use crate::memory::UIO_MAXIOV;
use crate::service::MOST_DATA_BUFFERS;
use crate::socket::LONGEST_ADDRESS;

#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

struct Outgoing {
    address: *const c_void,
    address_length: socklen_t,
    buffers: *const iovec,
    count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Payload {
    Buffers,
    Gathered,
}

impl Outgoing {
    fn names_address(&self) -> bool {
        !self.address.is_null() && self.address_length != 0
    }

    fn bounded_address_length(&self) -> Result<socklen_t, Errno> {
        if c_int::try_from(self.address_length).is_err() {
            return Err(Errno(libc::EINVAL));
        }
        Ok(self.address_length.min(LONGEST_ADDRESS as socklen_t))
    }

    fn payload(&self) -> Result<Payload, Errno> {
        if self.count > UIO_MAXIOV {
            return Err(Errno(libc::EMSGSIZE));
        }
        if self.count != 0 && self.buffers.is_null() {
            return Err(Errno(libc::EFAULT));
        }
        if self.count < MOST_DATA_BUFFERS { Ok(Payload::Buffers) } else { Ok(Payload::Gathered) }
    }
}
