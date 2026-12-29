// SPDX-License-Identifier: ISC

use std::io::Write;

use anyhow::{Context, bail};
use urf::monitor::DecodedFrame;
use urf::monitor::wire::{Event, Watch, Watched};
use urf::packet::Handle;
use urf::{dial, port};

#[derive(clap::Args)]
pub(crate) struct Command {
    #[arg(long, value_name = "ADDRESS")]
    pub(crate) sessions: dial::Address,
    #[arg(value_name = "PORT")]
    pub(crate) ports: Vec<port::Name>,
}

impl Command {
    pub(crate) async fn run(self, out: &mut impl Write) -> anyhow::Result<()> {
        let Self { sessions, ports } = self;
        let channel =
            dial::dial(&sessions).await.with_context(|| format!("packetd at {sessions}"))?;
        let client = Handle::register_once(channel)
            .await
            .with_context(|| format!("packetd at {sessions} did not register a client"))?;
        let offered = client.ports().await.context("Ports")?;
        let offered: Vec<port::Name> = offered.into_iter().map(|port| port.name).collect();
        let watch = watch(ports, &offered)?;
        let ended = client.registration().borrow().over();
        let mut monitor = client.monitor(watch).await.context("Monitor")?;
        loop {
            let event = tokio::select! {
                biased;
                Some(event) = monitor.next() => event,
                () = ended.cancelled() => bail!("packetd ended the stream of frames"),
            };
            if let Some(text) = shown(&event) {
                writeln!(out, "{text}")?;
                out.flush()?;
            }
        }
    }
}

pub(crate) fn watch(ports: Vec<port::Name>, offered: &[port::Name]) -> anyhow::Result<Watch> {
    if let Some(unknown) = ports.iter().find(|port| !offered.contains(port)) {
        let offered: Vec<&str> = offered.iter().map(port::Name::as_str).collect();
        bail!("packetd has no port {unknown}; its ports are {}", offered.join(", "));
    }
    Ok(Watch { watched: Watched::Frames, ports, directions: Vec::new(), ax25: None, arngll: None })
}

pub(crate) fn shown(event: &Event) -> Option<String> {
    match event {
        Event::Observed(seen) => DecodedFrame::read(seen).map(|decoded| decoded.full_text),
        Event::Dropped(count) => {
            Some(format!("frames dropped because packetctl read too slowly: {count}"))
        }
        Event::Heard(_) => None,
    }
}
