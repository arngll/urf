// SPDX-License-Identifier: ISC

use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, bail};
use urf::monitor::DecodedFrame;
use urf::monitor::wire::{Event, Watch, Watched};
use urf::packet::Handle;
use urf::{dial, port};

use crate::capture::Capture;

#[derive(clap::Args)]
pub(crate) struct Command {
    #[arg(value_name = "PORT")]
    pub(crate) ports: Vec<port::Name>,

    #[arg(long, value_name = "FILE")]
    pub(crate) capture: Option<PathBuf>,
}

impl Command {
    pub(crate) async fn run(
        self,
        server: &dial::Address,
        out: &mut impl Write,
    ) -> anyhow::Result<()> {
        let channel = dial::dial(server).await.with_context(|| format!("packetd at {server}"))?;
        let client = Handle::register_once(channel)
            .await
            .with_context(|| format!("packetd at {server} did not register a client"))?;
        let offered = client.ports().await.context("Ports")?;
        let offered: Vec<port::Name> = offered.into_iter().map(|port| port.name).collect();
        let watch = watch(self.ports, &offered)?;
        let mut monitor = client.monitor(watch).await.context("Monitor")?;
        let mut capture = self.capture.as_deref().map(Capture::create).transpose()?;
        while let Some(event) = monitor.next().await {
            if let (Some(capture), Event::Observed(seen)) = (&mut capture, &event) {
                capture.save(seen).context("the capture cannot be written")?;
            }
            if let Some(text) = shown(&event) {
                writeln!(out, "{text}")?;
                out.flush()?;
            }
        }
        bail!("packetd ended the stream of frames")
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
        Event::Observed(seen) => Some(DecodedFrame::read(seen).full_text),
        Event::Dropped(count) => {
            Some(format!("frames dropped because packetctl read too slowly: {count}"))
        }
        Event::Heard(_) => None,
    }
}
