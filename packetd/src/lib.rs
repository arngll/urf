// SPDX-License-Identifier: ISC

//! What the packetd binaries share: the node, the two modem-shaped
//! transports and the caller each have a main of their own, and this
//! library is the one place for what more than one of them needs.

pub mod fault;
pub mod modems;
