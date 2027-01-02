// SPDX-License-Identifier: ISC

use std::io::Write;
use std::time::Duration;

use anyhow::{Context, bail};
use urf::arngll::wire::{Arngll, Destination, ListenEvent};
use urf::packet::calls::{Ax25, Bind};
use urf::packet::{Arrival, Endpoint, Handle};
use urf::{arngll, ax25, dial, port};

use super::id;
use super::remote::time;

#[derive(clap::Args)]
pub(crate) struct Command {
    port: port::Name,
    #[arg(long, value_name = "ADDRESS")]
    from: String,
    #[arg(long)]
    arngll: bool,
    #[arg(long, value_name = "TIME", value_parser = time)]
    timeout: Option<Duration>,
}

enum Listening {
    Ax25(Endpoint<Ax25>),
    Arngll(Endpoint<Arngll>),
}

impl Command {
    pub(crate) async fn run(
        self,
        server: &dial::Address,
        out: &mut impl Write,
    ) -> anyhow::Result<()> {
        let client = super::client(server).await?;
        let mut listening = self.listen(&client).await.with_context(|| self.from.clone())?;
        eprintln!("listening on port {}", self.port);
        let Some(timeout) = self.timeout else {
            return print(&mut listening, out).await;
        };
        tokio::time::timeout(timeout, print(&mut listening, out)).await.unwrap_or(Ok(()))
    }

    async fn listen(&self, client: &Handle) -> anyhow::Result<Listening> {
        let port = self.port.clone();
        if self.arngll {
            let address = arngll::Address::parse(&self.from)?;
            let name = arngll::wire::Name { address, port, groups: Vec::new(), protocols: None };
            return Ok(Listening::Arngll(client.bind(arngll::wire::Bind { name }).await?));
        }
        let name = ax25::wire::Name::new(id(&self.from)?.into(), vec![port]);
        let bind = Bind { name, backlog: None, answer_time: None };
        Ok(Listening::Ax25(client.bind(bind).await?))
    }
}

async fn print(listening: &mut Listening, out: &mut impl Write) -> anyhow::Result<()> {
    while let Some(line) = listening.heard().await {
        writeln!(out, "{line}")?;
        out.flush()?;
    }
    bail!("packetd ended the endpoint")
}

impl Listening {
    async fn heard(&mut self) -> Option<String> {
        loop {
            match self {
                Self::Ax25(endpoint) => {
                    if let Arrival::Packet(ui) = endpoint.next().await? {
                        return Some(ui_shown(&ui));
                    }
                }
                Self::Arngll(endpoint) => {
                    if let ListenEvent::Received(message) = endpoint.next().await? {
                        return Some(arngll_shown(&message));
                    }
                }
            }
        }
    }
}

pub(crate) fn ui_shown(ui: &ax25::wire::Received) -> String {
    let (src, dst, pid) = (ui.source, ui.destination, ui.pid);
    let via: Vec<String> = ui.via.iter().map(|hop| hop.id.to_string()).collect();
    let via = if via.is_empty() { String::new() } else { format!(" via {}", via.join(",")) };
    format!("AX.25 {src} > {dst}{via} pid {pid:#04x} on port {}: {}", ui.port, text(&ui.info))
}

pub(crate) fn arngll_shown(message: &arngll::wire::Received) -> String {
    let destination = match &message.destination {
        Destination::Station(station) => station.to_string(),
        Destination::AllStations => "all stations".into(),
        Destination::Group(group) => format!("group {group}"),
    };
    let relayed = message.relayed.as_ref().map(|relayed| {
        let way = relayed.direction.map(|way| format!(", {way}")).unwrap_or_default();
        format!(" via {}{way}", relayed.relay)
    });
    format!(
        "ARNGLL {} > {destination}{} on port {}: {}",
        message.source,
        relayed.unwrap_or_default(),
        message.port,
        text(&message.payload)
    )
}

fn text(octets: &[u8]) -> String {
    let text = String::from_utf8_lossy(octets);
    text.chars().map(|ch| if ch.is_control() { '.' } else { ch }).collect()
}
