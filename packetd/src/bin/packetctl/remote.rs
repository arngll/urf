// SPDX-License-Identifier: ISC

use std::time::Duration;

use anyhow::Context;
use urf::ax25::wire::{Name, Path};
use urf::packet::calls::{Ax25, Bind};
use urf::packet::{Endpoint, Handle};
use urf::{dial, port, station};

#[derive(clap::Args)]
pub(crate) struct Remote {
    #[arg(value_name = "STATION")]
    pub(crate) address: station::Id,
    pub(crate) port: port::Name,
    #[arg(long, value_name = "ADDRESS")]
    pub(crate) from: station::Id,
    #[arg(long, value_name = "DIGIPEATER")]
    via: Vec<station::Id>,
    #[arg(long, value_name = "TIME", default_value = "10s", value_parser = time)]
    pub(crate) timeout: Duration,
}

pub(crate) fn time(text: &str) -> Result<Duration, String> {
    urf::kdl::duration_text(text).ok_or_else(|| "not a time such as \"10s\"".to_owned())
}

pub(crate) struct Bound {
    pub(crate) client: Handle,
    _endpoint: Endpoint<Ax25>,
}

impl Remote {
    pub(crate) fn path(&self) -> anyhow::Result<Path> {
        super::digipeaters(self.via.clone())
    }

    pub(crate) async fn bound(&self, server: &dial::Address) -> anyhow::Result<Bound> {
        let client = super::client(server).await?;
        let name = Name::new(self.from.into(), vec![self.port.clone()]);
        let asked = Bind { name, backlog: None, answer_time: None };
        let endpoint = client.bind::<Ax25>(asked).await.with_context(|| format!("{}", self.from));
        Ok(Bound { client, _endpoint: endpoint? })
    }
}
