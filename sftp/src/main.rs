// SPDX-License-Identifier: ISC

use std::path::PathBuf;

use anyhow::Context as _;
use tokio::net::UnixStream;

use urf::station::Socket;
use urf::station::lookup::Service;
use urf::telemetry::TelemetryConfig;
use urf::types::station;
use urf_sftp::SftpSession;

fn channel() -> std::io::Result<UnixStream> {
    let channel = std::os::unix::net::UnixStream::from(urf::station::handed_connection()?);
    channel.set_nonblocking(true)?;
    UnixStream::from_std(channel)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _telemetry = urf::telemetry::init_to_stderr("sftp", &TelemetryConfig::default())?;
    let channel = channel().context("sftp serves the channel on descriptor 0")?;
    let user = std::env::var("URF_REMOTE_USER").context("URF_REMOTE_USER is unset")?;
    let user = station::Id::parse(&user).context("URF_REMOTE_USER is no station ID")?;
    let config = PathBuf::from(std::env::var_os("URF_CONFIG").context("URF_CONFIG is unset")?);
    let config = urf::config::load(&config)?;
    let station = Socket::inherited().await?;
    let messagesd =
        station.lookup().find(Service::Messagesd).await.context("cannot find messagesd")?;
    let messages = messagesd_client::Client::at(&messagesd)?.messages;
    log::info!("SFTP for {user}");
    let sftp = SftpSession::new(messages, config.station.id, *user.operator());
    urf_sftp::serve(sftp, channel).await?;
    Ok(())
}
