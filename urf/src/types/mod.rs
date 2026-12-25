// SPDX-License-Identifier: ISC

//! The domain's types: who a station is, where it is, how it is
//! addressed on each protocol, and the words a BBS message is made of.

#[cfg(feature = "full")]
pub mod abtp;
pub mod aprs;
pub mod ax25;
pub mod circuit;
pub mod convers;
#[cfg(feature = "full")]
pub mod email;
#[cfg(feature = "full")]
pub mod fwd_history;
pub mod geo;
#[cfg(feature = "full")]
pub mod ha;
#[cfg(feature = "full")]
pub mod message;
#[cfg(feature = "full")]
pub mod mheard;
#[cfg(feature = "full")]
pub mod user;
#[cfg(feature = "full")]
pub mod wp;
