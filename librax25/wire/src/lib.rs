// SPDX-License-Identifier: ISC

use std::ffi::CStr;

mod head;
pub mod ioctl;
mod message;
mod name;
pub mod option;
mod owner;
mod reply;
mod request;
mod time;

#[cfg(test)]
mod tests;

pub use head::Head;
pub use message::Error;
pub use name::{Family, Kind, Name, NameError};
pub use owner::{Owner, SOCK_PACKET, SOCK_TYPE_MASK, owner};
pub use reply::{Reply, ReplyHead};
pub use request::{Call, Interrupted, Request};
pub use time::{Monotonic, monotonic};

pub const SOCKET_PATH: &str = "/run/lsockemud/lsockemud.sock";
pub const SOCKET_VARIABLE_CSTR: &CStr = c"RAX25_SOCKET";
pub const SOCKET_VARIABLE: &str = match SOCKET_VARIABLE_CSTR.to_str() {
    Ok(name) => name,
    Err(_) => panic!("the variable's name is ASCII"),
};
pub const VERSION: u8 = 1;
pub const LONGEST_MESSAGE: usize = 65_536;
