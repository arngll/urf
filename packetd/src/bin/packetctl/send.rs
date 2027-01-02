// SPDX-License-Identifier: ISC

use std::io::Write;

use anyhow::bail;
use bytes::Bytes;
use urf::arngll::wire::{Destination, Sent};
use urf::ax25::wire::ClientPid;
use urf::{arngll, ax25, dial, port};

use super::{id, path};

#[derive(clap::Args)]
pub(crate) struct Command {
    station: String,
    port: port::Name,
    text: String,
    #[arg(long, value_name = "ADDRESS")]
    from: String,
    #[arg(long, value_name = "DIGIPEATER", conflicts_with = "arngll")]
    via: Vec<String>,
    #[arg(long, default_value_t = 0xF0, conflicts_with = "arngll")]
    pid: u8,
    #[arg(long)]
    arngll: bool,
    #[arg(long, value_name = "ADDRESS", requires = "arngll")]
    relay: Option<String>,
    #[arg(long, requires = "arngll")]
    no_ack: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Datagram {
    Ui(ax25::wire::Send),
    Arngll(arngll::wire::Send),
}

impl Command {
    pub(crate) async fn run(
        self,
        server: &dial::Address,
        out: &mut impl Write,
    ) -> anyhow::Result<()> {
        let datagram = self.datagram()?;
        let client = super::client(server).await?;
        match datagram {
            Datagram::Ui(ui) => {
                client.send(ui).await?;
                writeln!(out, "sent to {} on port {}", self.station, self.port)?;
            }
            Datagram::Arngll(message) => {
                let sent = client.send_arngll(message).await?;
                writeln!(out, "{}", self.outcome(sent)?)?;
            }
        }
        Ok(())
    }

    pub(crate) fn datagram(&self) -> anyhow::Result<Datagram> {
        let (port, text) = (self.port.clone(), Bytes::from(self.text.clone()));
        if !self.arngll {
            return Ok(Datagram::Ui(ax25::wire::Send {
                port,
                source: id(&self.from)?,
                destination: id(&self.station)?,
                via: path(&self.via)?,
                pid: ClientPid::try_from(self.pid)?,
                info: text,
                mode: None,
            }));
        }
        Ok(Datagram::Arngll(arngll::wire::Send {
            port,
            source: arngll::Address::parse(&self.from)?,
            destination: Destination::Station(arngll::Address::parse(&self.station)?),
            relay: self.relay.as_deref().map(arngll::Address::parse).transpose()?,
            acknowledge: Some(!self.no_ack),
            payload: text,
            mode: None,
            protocol: None,
        }))
    }

    pub(crate) fn outcome(&self, sent: Sent) -> anyhow::Result<String> {
        let Self { station, port, .. } = self;
        match sent {
            Sent { acknowledged: true, tries } => {
                Ok(format!("acknowledged by {station} on port {port}, try {tries}"))
            }
            Sent { .. } if self.no_ack => Ok(format!("sent to {station} on port {port}")),
            Sent { tries: 1, .. } => bail!("no acknowledgment from {station} after 1 try"),
            Sent { tries, .. } => bail!("no acknowledgment from {station} after {tries} tries"),
        }
    }
}
