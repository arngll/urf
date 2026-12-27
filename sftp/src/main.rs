// SPDX-License-Identifier: ISC

use std::path::PathBuf;

use anyhow::Context as _;
use tokio::net::UnixStream;

use internet_utils::rfc822;
use urf::station;
use urf::stationd::Socket;
use urf::stationd::lookup::Service;
use urf::stationd::variables::{CONFIG, REMOTE_USER};
use urf::telemetry::TelemetryConfig;
use urf_sftp::SftpSession;

fn channel() -> std::io::Result<UnixStream> {
    let channel = std::os::unix::net::UnixStream::from(urf::stationd::handed_connection()?);
    channel.set_nonblocking(true)?;
    UnixStream::from_std(channel)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _telemetry = urf::telemetry::init_to_stderr("sftp", &TelemetryConfig::default())?;
    let channel = channel().context("sftp serves the channel on descriptor 0")?;
    let user = std::env::var(REMOTE_USER).with_context(|| format!("{REMOTE_USER} is unset"))?;
    let user =
        user.parse::<station::Id>().with_context(|| format!("{REMOTE_USER} is no station ID"))?;
    let config = std::env::var_os(CONFIG).with_context(|| format!("{CONFIG} is unset"))?;
    let config = urf_config::load(&PathBuf::from(config))?;
    let station = Socket::inherited().await?;
    let messagesd =
        station.lookup().find(Service::Messagesd).await.context("cannot find messagesd")?;
    let messages = messagesd_client::Client::at(&messagesd).messages;
    let home = rfc822::Station { id: config.station.id, charset: config.mail_charset() };
    log::info!("SFTP for {user}");
    let sftp = SftpSession::new(messages, home, *user.operator());
    urf_sftp::serve(sftp, channel).await?;
    Ok(())
}
