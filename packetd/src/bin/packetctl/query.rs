// SPDX-License-Identifier: ISC

use std::io::Write;

use anyhow::Context;
use bytes::Bytes;
use urf::ax25::wire::{Parameters, Queried, Query, XidAnswer};
use urf::{dial, station};

use super::remote::Remote;

#[derive(clap::Args)]
pub(crate) struct Command {
    #[command(flatten)]
    pub(crate) remote: Remote,
}

impl Command {
    pub(crate) async fn run(
        self,
        server: &dial::Address,
        out: &mut impl Write,
    ) -> anyhow::Result<()> {
        let Remote { address, port, from, timeout, .. } = &self.remote;
        let bound = self.remote.bound(server).await?;
        let query = Query {
            port: port.clone(),
            source: *from,
            destination: *address,
            via: self.remote.path()?,
            mode: None,
        };
        let queried = tokio::time::timeout(*timeout, bound.client.query(query)).await;
        let queried = queried
            .with_context(|| format!("{address} did not answer on {port} within {timeout:?}"))??;
        for line in answered(*address, &queried) {
            writeln!(out, "{line}")?;
        }
        Ok(())
    }
}

pub(crate) fn answered(station: station::Id, queried: &Queried) -> Vec<String> {
    let time = queried.elapsed.as_secs_f64();
    match &queried.answer {
        XidAnswer::Named(named) => {
            let answered = format!("{station} answered with an XID in {time:.3} s");
            std::iter::once(answered).chain(parameters(named)).collect()
        }
        XidAnswer::Refused(frame) => vec![format!(
            "{station} refused the XID with {frame} in {time:.3} s: as far as this shows, it \
             speaks AX.25 2.0 only"
        )],
        XidAnswer::Unreadable(info) => vec![format!(
            "{station} answered in {time:.3} s with an XID that cannot be read, {} octets: {}",
            info.len(),
            hexadecimal(info)
        )],
    }
}

fn parameters(named: &Parameters) -> Vec<String> {
    use urf::ax25::codec::xid::HdlcOptions;
    let mut lines = Vec::new();
    if let Some(functions) = named.functions {
        let options = functions.options();
        let segments = if options.contains(HdlcOptions::SEGMENTER) { "yes" } else { "no" };
        lines.push(format!("modulo: {}", options.moduli()));
        lines.push(format!("reject: {}", options.rejects()));
        lines.push(format!("segmentation: {segments}"));
    }
    lines.extend(named.receive_info.map(|n1| format!("longest information field: {n1} octets")));
    lines.extend(named.receive_window.map(|k| format!("window: {k} frames")));
    lines.extend(named.t1.map(|t1| format!("acknowledgment timer T1: {} ms", t1.as_millis())));
    lines.extend(named.n2.map(|n2| format!("retries N2: {n2}")));
    if named.compression {
        lines.push("compression: yes".to_owned());
    }
    if lines.is_empty() {
        lines.push("it named no parameter".to_owned());
    }
    lines
}

fn hexadecimal(octets: &Bytes) -> String {
    octets.iter().map(|octet| format!("{octet:02X}")).collect::<Vec<_>>().join(" ")
}
