// SPDX-License-Identifier: ISC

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

pub use message::Error;
pub use name::{Family, Kind, Name, NameError};
pub use owner::{Owner, owner};
pub use reply::Reply;
pub use request::{Call, Interrupted, Request};
pub use time::Monotonic;

pub const SOCKET_PATH: &str = "/run/lsockemud/lsockemud.sock";
pub const SOCKET_VARIABLE: &str = "RAX25_SOCKET";
pub const VERSION: u8 = 1;
pub const LONGEST_MESSAGE: usize = 65_536;
