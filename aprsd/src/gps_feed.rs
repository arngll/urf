// SPDX-License-Identifier: ISC

use std::time::Duration;

use aprsd::config::AprsGps;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use urf::silence::unless_silent;

use crate::handle::Handle;

const MAX_BACKOFF: Duration = Duration::from_secs(300);

pub(crate) fn spawn(gps: &AprsGps, handle: Handle, cancel: CancellationToken) -> JoinHandle<()> {
    let address = format!("{}:{}", gps.host, gps.port);
    let silence = Duration::from_secs(gps.smart.fast_rate.into());
    tokio::spawn(async move {
        let backoff = urf::retry::Backoff::spread(Duration::from_secs(5), MAX_BACKOFF);
        let what = format!("GPS: {address}");
        let mut redial = urf::retry::Redial::new(backoff, &cancel, &what);
        while let Some(feed) = redial.connected(|| TcpStream::connect(&address)).await {
            match follow(feed, silence, &handle).await {
                Ok(()) => tracing::warn!("GPS: {address} closed the feed"),
                Err(e) => tracing::warn!("GPS: {address}: {e}"),
            }
        }
    })
}

async fn follow(
    feed: impl AsyncRead + Unpin,
    silence: Duration,
    handle: &Handle,
) -> std::io::Result<()> {
    let mut lines = BufReader::new(feed).split(b'\n');
    while let Some(line) = unless_silent("the feed", silence, lines.next_segment()).await?? {
        if let Some(fix) = aprsd::gps::fix(String::from_utf8_lossy(&line).trim_end())
            && handle.fix(fix).await.is_err()
        {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use aprsd::config::{AprsGps, SmartBeaconConfig};
    use tokio::io::AsyncWriteExt;
    use tokio::time::Instant;
    use tokio_util::sync::CancellationToken;

    use crate::handle::{Command, Handle};

    const A_MINUTE: Duration = Duration::from_secs(60);
    const NO_FIX: &[u8] = b"$GPRMC,123519,V,,,,,,,230394,,,N*51\r\n";
    const FIX: &[u8] = b"$GPRMC,123520,A,4736.000,N,12218.000,W,070.0,090.0,150127,,,A*65\r\n";

    #[tokio::test]
    async fn each_fix_on_the_feed_reaches_the_task() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let (mut gps, _) = listener.accept().await.unwrap();
            gps.write_all(
                b"$GPGSV,3,1,11,03,03,111,00,04,15,270,00,06,01,010,00,13,06,292,00*74\r\n\
                  garbage\xFF\r\n\
                  $GPRMC,123520,A,4736.000,N,12218.000,W,070.0,090.0,150127,,,A*65\r\n",
            )
            .await
            .unwrap();
        });
        let (tx, mut commands) = tokio::sync::mpsc::channel(4);
        let gps = tokio::net::TcpStream::connect(&address).await.unwrap();
        super::follow(gps, A_MINUTE, &Handle::new(tx, None)).await.unwrap();
        let fixes: Vec<aprsd::gps::Fix> = std::iter::from_fn(|| match commands.try_recv() {
            Ok(Command::Fix(fix)) => Some(fix),
            _ => None,
        })
        .collect();
        assert_eq!(
            fixes,
            [aprsd::gps::fix("$GPRMC,123520,A,4736.000,N,12218.000,W,070.0,090.0,150127,,,A*65")
                .unwrap()]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_feed_that_sends_nothing_within_the_limit_is_silent() {
        let (mut receiver, gps) = tokio::io::duplex(1024);
        let (tx, _commands) = tokio::sync::mpsc::channel(4);
        let start = Instant::now();
        receiver.write_all(FIX).await.unwrap();
        let ended = super::follow(gps, A_MINUTE, &Handle::new(tx, None)).await;
        assert_eq!(ended.unwrap_err().to_string(), "the feed has sent nothing for 1m");
        assert_eq!(start.elapsed(), A_MINUTE);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_receiver_that_has_no_fix_yet_is_kept() {
        let (mut receiver, gps) = tokio::io::duplex(1024);
        let (tx, mut commands) = tokio::sync::mpsc::channel(4);
        tokio::spawn(async move {
            for _ in 0..30 {
                tokio::time::sleep(Duration::from_secs(59)).await;
                receiver.write_all(NO_FIX).await.unwrap();
            }
            receiver.write_all(FIX).await.unwrap();
        });
        super::follow(gps, A_MINUTE, &Handle::new(tx, None)).await.unwrap();
        assert!(matches!(commands.try_recv(), Ok(Command::Fix(_))));
    }

    #[tokio::test]
    async fn a_feed_silent_for_as_long_as_fast_rate_is_dialed_again() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gps = AprsGps {
            host: "127.0.0.1".to_owned(),
            port: listener.local_addr().unwrap().port(),
            smart: SmartBeaconConfig { fast_rate: 90, ..SmartBeaconConfig::default() },
        };
        let (tx, mut commands) = tokio::sync::mpsc::channel(4);
        super::spawn(&gps, Handle::new(tx, None), CancellationToken::new());
        let (mut silent, _) = listener.accept().await.unwrap();
        let start = Instant::now();
        silent.write_all(FIX).await.unwrap();
        assert!(matches!(commands.recv().await, Some(Command::Fix(_))));
        tokio::time::pause();
        let again = tokio::time::timeout(Duration::from_secs(3600), listener.accept()).await;
        again.expect("aprsd dials the feed again").unwrap();
        let took = start.elapsed().as_secs();
        assert!((95..=100).contains(&took), "fast_rate, then the first wait to redial: {took}");
    }
}
