// SPDX-License-Identifier: ISC

//! il2p-test's coder, driven through tools/il2p-reference.c.

use std::error::Error;

use testutil::coder::Coder;

pub(crate) struct Reference(Coder);

impl Reference {
    pub(crate) fn spawn(program: &str, sync_tolerance: u32) -> Result<Self, Box<dyn Error>> {
        Ok(Self(Coder::spawn(program, &[sync_tolerance.to_string()])?))
    }

    fn ask(&mut self, command: char, bytes: &[u8]) -> Result<String, Box<dyn Error>> {
        self.0.ask(&format!("{command} {}", hex::encode(bytes)))
    }

    /// Encodes the packet with il2p-test, including the trailing CRC.
    pub(crate) fn encode(&mut self, packet: &[u8]) -> Result<Vec<u8>, Box<dyn Error>> {
        Ok(hex::decode(self.ask('E', packet)?)?)
    }

    /// Encodes the packet with il2p-test, using a Type 0 header.
    pub(crate) fn encode_type_0(&mut self, packet: &[u8]) -> Result<Vec<u8>, Box<dyn Error>> {
        Ok(hex::decode(self.ask('T', packet)?)?)
    }

    /// Decodes `wire` with il2p-test and returns the packet, or il2p-test's
    /// result code if it fails.
    pub(crate) fn decode(
        &mut self,
        wire: &[u8],
    ) -> Result<Result<Vec<u8>, String>, Box<dyn Error>> {
        let answer = self.ask('D', wire)?;
        Ok(match answer.strip_prefix("ok ") {
            Some(packet) => Ok(hex::decode(packet)?),
            None => Err(answer),
        })
    }
}
