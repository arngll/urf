// SPDX-License-Identifier: ISC

//! What the modem binaries have in common: how much a channel holds
//! for a listener that is behind, how a listener hears every channel
//! at once, the answers a modem gives, and the `name=value` arguments
//! on their command lines.

use std::fmt::Display;
use std::pin::Pin;
use std::str::FromStr;

use camino::Utf8Path;
use modem_api as modem;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::{Stream, StreamExt};
use tonic::{Response, Status};
use urf::listen::Listen;
use urf::port_file::Listeners;

/// How many frames a channel holds for a listener that is behind.
///
/// A real receiver misses what it is not listening for, so dropping is
/// the honest behavior here; it is reported rather than hidden.
pub const CHANNEL_DEPTH: usize = 256;

/// Everything on every channel, as one stream: what `first` hears and
/// what each of `rest` does.  A listener that fell behind is told so
/// in the log and misses what it missed.
pub fn every_channel<T: Clone + Send + 'static>(
    first: broadcast::Receiver<T>,
    rest: impl Iterator<Item = broadcast::Receiver<T>>,
) -> Pin<Box<dyn Stream<Item = T> + Send>> {
    let merged = rest.fold(
        Box::pin(BroadcastStream::new(first)) as Pin<Box<dyn Stream<Item = _> + Send>>,
        |acc, next| Box::pin(acc.merge(BroadcastStream::new(next))),
    );
    Box::pin(merged.filter_map(|item| match item {
        Ok(heard) => Some(heard),
        Err(e) => {
            tracing::warn!(error = ?e, "a listener fell behind and missed frames");
            None
        }
    }))
}

/// The answer to a transmit the modem took.
pub fn accepted() -> modem::TransmitResponse {
    modem::TransmitResponse { accepted: true, ..Default::default() }
}

/// The answer to a transmit the modem would not take, and why.
pub fn refused(error: String) -> modem::TransmitResponse {
    modem::TransmitResponse { error, ..Default::default() }
}

pub fn too_late() -> modem::TransmitResponse {
    let error = "the frame was not sent before its deadline".to_owned();
    modem::TransmitResponse { too_late: true, ..refused(error) }
}

/// A carrier-detect event for `channel` saying `up`.  What a real
/// modem measures of the signal is zero: there is none.
pub fn carrier_event(channel: &str, up: bool) -> modem::DcdEvent {
    modem::DcdEvent {
        channel: channel.to_owned(),
        carrier_detected: up,
        signal_rms: 0.0,
        noise_rms: 0.0,
        snr_db: 0.0,
        timestamp_ns: 0,
    }
}

pub fn no_channel(name: &str) -> Status {
    Status::not_found(unknown_channel(name))
}

pub fn unknown_channel(name: &str) -> String {
    format!("unknown channel: '{name}'")
}

pub fn channel_list(
    names: impl IntoIterator<Item = String>,
    audio_device: &str,
) -> Response<modem::ListChannelsResponse> {
    Response::new(modem::ListChannelsResponse {
        channels: names
            .into_iter()
            .map(|channel| modem::ChannelInfo {
                channel,
                audio_device: audio_device.to_owned(),
                sample_rate: 0,
                modulations: vec![],
                framing: vec![],
            })
            .collect(),
    })
}

pub fn no_statistics() -> Result<Response<modem::ChannelStatsResponse>, Status> {
    // Counting frames is a real modem's business; this one keeps
    // no statistics rather than reporting zeros that look like a
    // quiet channel.
    Err(Status::unimplemented("this modem keeps no statistics"))
}

async fn listening(
    name: &str,
    listen: &Listen,
    mut listeners: Listeners,
    port_file: Option<&Utf8Path>,
) -> anyhow::Result<urf::listen::Bound> {
    let bound = urf::listen::bind(listen).await?;
    let at = bound.at()?;
    tracing::info!("{name} is listening on {at}");
    if let Listen::Tcp(at) = at {
        listeners.add("modem", at);
    }
    listeners.publish(port_file)?;
    Ok(bound)
}

pub async fn serve<M: modem::modem_server::Modem>(
    name: &str,
    listen: &Listen,
    modem: modem::modem_server::ModemServer<M>,
    listeners: Listeners,
    port_file: Option<&Utf8Path>,
) -> anyhow::Result<()> {
    let bound = listening(name, listen, listeners, port_file).await?;
    urf::listen::serve(bound.incoming(), tonic::transport::Server::builder().add_service(modem))
        .await?;
    Ok(())
}

/// A `name=value` argument: the name, and the value read as a `T`.
/// `form` is what the whole argument looks like and `what` what the
/// value is, for the errors.
pub fn named<T>(text: &str, form: &str, what: &str) -> Result<(String, T), String>
where
    T: FromStr,
    T::Err: Display,
{
    let (name, value) = text.split_once('=').ok_or_else(|| format!("'{text}' is not {form}"))?;
    if name.is_empty() {
        return Err(format!("'{text}' has no name before the ="));
    }
    let value = value.parse().map_err(|e| format!("'{value}' is not {what}: {e}"))?;
    Ok((name.to_owned(), value))
}

#[cfg(test)]
mod tests;
