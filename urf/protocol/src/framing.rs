// SPDX-License-Identifier: ISC

use std::time::Duration;

use crate::ax25::Modulus;

pub const FX25_BLOCK_DATA: usize = 239;
pub const IL2P_PAYLOAD: usize = 1023;
pub const IEEE802154_PAYLOAD: usize = 125;
pub const HDLC_ENCODED: usize = 8192;
pub const LONGEST_BURST: Duration = Duration::from_millis(4500);

pub const FX25_SURE_FRAME: usize = (FX25_BLOCK_DATA - FLAGS) * 5 / 6 - FCS;

const FLAGS: usize = 2;
const FCS: usize = 2;
pub const ADDRESS: usize = 7;
const PID: usize = 1;

const fn header(modulus: Modulus, digipeaters: usize) -> usize {
    let control = match modulus {
        Modulus::Mod8 => 1,
        Modulus::Mod128 => 2,
    };
    (2 + digipeaters) * ADDRESS + control + PID
}

pub const fn info_in(frame: usize, modulus: Modulus, digipeaters: usize) -> usize {
    frame.saturating_sub(header(modulus, digipeaters))
}

pub const fn frame_in_hdlc(encoded: usize) -> usize {
    encoded.saturating_sub(FLAGS + FCS)
}

pub const fn overhead(modulus: Modulus, digipeaters: usize) -> usize {
    FLAGS + header(modulus, digipeaters) + FCS
}

#[cfg(test)]
mod tests;
