// SPDX-License-Identifier: ISC

use anyhow::Context as _;

use internet_utils::handler::{Given, Handler, Opened};
use internet_utils::services;
use urf::config::FtpConfig;
use urf::stationd::lookup::Lookup;

async fn converse(
    opened: Opened,
    settings: FtpConfig,
    given: Given,
    lookup: Lookup,
) -> anyhow::Result<()> {
    let Opened::Plain { stream, upgrade } = opened else {
        anyhow::bail!("an FTP client asks for TLS with AUTH TLS");
    };
    match tokio::try_join!(services::userd(&lookup), services::messagesd(&lookup)) {
        Ok((users, messagesd)) => {
            let ports = settings.passive_ports;
            let (auth, messages) = (users.auth, messagesd.messages);
            urf_ftp::serve(stream, upgrade.as_ref(), ports, auth, given.station, messages).await?;
        }
        Err(why) => {
            log::error!("FTP {}: turned away: {:#}", given.remote, anyhow::Error::from(why));
            services::turn_away(stream, urf_ftp::UNAVAILABLE).await?;
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let handler =
        Handler::started().await.context("ftp serves one connection, as stationd starts it")?;
    let settings = FtpConfig::parse(&handler.settings)?.context("the ftp block has no address")?;
    let given = handler.given.clone();
    let lookup = handler.station.lookup();
    handler.serve(|opened| converse(opened, settings, given, lookup)).await;
    Ok(())
}
