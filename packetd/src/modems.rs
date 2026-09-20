// SPDX-License-Identifier: MIT

//! What the modem binaries have in common: how much a channel holds
//! for a listener that is behind, how a listener hears every channel
//! at once, the answers a modem gives, and the `name=value` arguments
//! on their command lines.  ether and axudp include this by path, as
//! they do `listen.rs`, having no crate of their own to share it
//! through.

use std::fmt::Display;
use std::pin::Pin;
use std::str::FromStr;

use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::{Stream, StreamExt};
use tonic::Response;

use super::modem;

/// How many frames a channel holds for a listener that is behind.
///
/// A real receiver misses what it is not listening for, so dropping is
/// the honest behaviour here; it is reported rather than hidden.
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
pub fn accepted() -> Response<modem::TransmitResponse> {
    Response::new(modem::TransmitResponse {
        accepted: true,
        error: String::new(),
    })
}

/// The answer to a transmit the modem would not take, and why.
pub fn refused(error: String) -> Response<modem::TransmitResponse> {
    Response::new(modem::TransmitResponse {
        accepted: false,
        error,
    })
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

/// A `name=value` argument: the name, and the value read as a `T`.
/// `form` is what the whole argument looks like and `what` what the
/// value is, for the errors.
pub fn named<T>(text: &str, form: &str, what: &str) -> Result<(String, T), String>
where
    T: FromStr,
    T::Err: Display,
{
    let (name, value) = text
        .split_once('=')
        .ok_or_else(|| format!("'{text}' is not {form}"))?;
    if name.is_empty() {
        return Err(format!("'{text}' has no name before the ="));
    }
    let value = value
        .parse()
        .map_err(|e| format!("'{value}' is not {what}: {e}"))?;
    Ok((name.to_owned(), value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_argument_is_a_name_and_a_value_or_says_what_is_wrong() {
        assert_eq!(
            named::<u64>("2m=40", "channel=ms", "a number of milliseconds"),
            Ok(("2m".to_owned(), 40))
        );
        assert_eq!(
            named::<u64>("2m", "channel=ms", "a number of milliseconds"),
            Err("'2m' is not channel=ms".to_owned())
        );
        assert_eq!(
            named::<u64>("=40", "channel=ms", "a number of milliseconds"),
            Err("'=40' has no name before the =".to_owned())
        );
        assert_eq!(
            named::<u64>("2m=soon", "channel=ms", "a number of milliseconds"),
            Err("'soon' is not a number of milliseconds: invalid digit found in string".to_owned())
        );
    }
}
