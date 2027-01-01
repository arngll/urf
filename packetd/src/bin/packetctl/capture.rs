// SPDX-License-Identifier: ISC

use std::borrow::Cow;
use std::fs::File;
use std::io::{BufWriter, ErrorKind, Write};
use std::path::Path;

use anyhow::{Context, bail};
use pcap_file::pcapng::PcapNgWriter;
use pcap_file::pcapng::blocks::enhanced_packet::{EnhancedPacketBlock, EnhancedPacketOption};
use pcap_file::pcapng::blocks::interface_description::{
    InterfaceDescriptionBlock, InterfaceDescriptionOption, InterfaceTsResolution,
};
use pcap_file::{DataLink, Endianness};
use urf::monitor::wire::{Direction, Frame, Observed};
use urf::port;

const FLAG_INBOUND: u32 = 1;
const FLAG_OUTBOUND: u32 = 2;
const NO_LIMIT: u32 = 0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Protocol {
    Ax25,
    Other,
}

impl Protocol {
    fn of(frame: &Frame) -> Self {
        match frame {
            Frame::Ax25(_) => Self::Ax25,
            Frame::Arngll(_) | Frame::Undecodable => Self::Other,
        }
    }
}

struct Interface {
    port: port::Name,
    protocol: Protocol,
}

impl Interface {
    fn description(&self) -> InterfaceDescriptionBlock<'static> {
        let (linktype, name) = match self.protocol {
            Protocol::Ax25 => (DataLink::AX25, self.port.to_string()),
            Protocol::Other => (DataLink::USER0, format!("{} (not AX.25)", self.port)),
        };
        InterfaceDescriptionBlock {
            linktype,
            snaplen: NO_LIMIT,
            options: vec![
                InterfaceDescriptionOption::IfName(name.into()),
                InterfaceDescriptionOption::IfTsResol(InterfaceTsResolution::NANO),
            ],
        }
    }
}

pub(crate) struct Capture<W: Write> {
    file: PcapNgWriter<W>,
    interfaces: Vec<Interface>,
}

impl Capture<BufWriter<File>> {
    pub(crate) fn create(path: &Path) -> anyhow::Result<Self> {
        match File::create_new(path) {
            Ok(file) => Self::begin(BufWriter::new(file)),
            Err(why) if why.kind() == ErrorKind::AlreadyExists => {
                bail!("{} already exists; a capture needs a new file", path.display())
            }
            Err(why) => Err(why).with_context(|| format!("cannot create {}", path.display())),
        }
    }
}

impl<W: Write> Capture<W> {
    fn begin(out: W) -> anyhow::Result<Self> {
        let mut file = PcapNgWriter::with_endianness(out, Endianness::Little)?;
        file.get_mut().flush()?;
        Ok(Self { file, interfaces: Vec::new() })
    }

    pub(crate) fn save(&mut self, seen: &Observed) -> anyhow::Result<()> {
        let flags = match seen.how.direction() {
            Direction::Received => FLAG_INBOUND,
            Direction::Transmitted => FLAG_OUTBOUND,
        };
        let since_1970 = seen.at.duration_since(jiff::Timestamp::UNIX_EPOCH);
        let packet = EnhancedPacketBlock {
            interface_id: self.interface(&seen.port, Protocol::of(&seen.frame))?,
            timestamp: since_1970.try_into()?,
            original_len: seen.octets.len().try_into()?,
            data: Cow::Borrowed(&seen.octets),
            options: vec![EnhancedPacketOption::Flags(flags)],
        };
        self.file.write_pcapng_block(packet)?;
        self.file.get_mut().flush()?;
        Ok(())
    }

    fn interface(&mut self, port: &port::Name, protocol: Protocol) -> anyhow::Result<u32> {
        let described = self
            .interfaces
            .iter()
            .position(|known| known.port == *port && known.protocol == protocol);
        if let Some(at) = described {
            return Ok(at.try_into()?);
        }
        let interface = Interface { port: port.clone(), protocol };
        self.file.write_pcapng_block(interface.description())?;
        let at = self.interfaces.len();
        self.interfaces.push(interface);
        Ok(at.try_into()?)
    }
}

#[cfg(test)]
mod tests;
