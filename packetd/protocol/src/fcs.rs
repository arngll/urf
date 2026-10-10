//! CRC-16/X.25: the frame check sequence HDLC puts after an AX.25
//! frame.  AXIP keeps it on the frame it carries, and an ARNGLL
//! acknowledgment names the frame it answers by it.

/// CRC-16/X.25 (CRC-CCITT, IBM SDLC).
pub const X25: crc::Crc<u16> = crc::Crc::<u16>::new(&crc::CRC_16_IBM_SDLC);

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests;
