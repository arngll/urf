// SPDX-License-Identifier: ISC

#[cfg(not(test))]
mod accept;
#[cfg(not(test))]
mod address;
mod ax25;
#[cfg(not(test))]
mod clock;
#[cfg(not(test))]
mod daemon;
#[cfg(not(test))]
mod environment;
#[cfg(not(test))]
mod errno;
mod field;
#[cfg(not(test))]
mod file;
#[cfg(not(test))]
mod interface;
#[cfg(not(test))]
mod ioctl;
#[cfg(not(test))]
mod kernel;
mod loop_port;
#[cfg(not(test))]
mod memory;
#[cfg(not(test))]
mod message;
#[expect(dead_code, reason = "only C programs read and write the file of stations heard")]
mod mheard;
#[cfg(not(test))]
mod monitor;
#[cfg(not(test))]
mod owner;
mod ports;
mod procnet;
#[cfg(not(test))]
mod receive;
mod rose;
#[cfg(not(test))]
mod send;
mod serial;
#[cfg(not(test))]
mod service;
#[cfg(not(test))]
mod signal;
#[cfg(not(test))]
mod socket;
#[cfg(not(test))]
mod static_text;
mod stream;
