// SPDX-License-Identifier: ISC

use std::time::Duration;

use backoff::backoff::Backoff;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::task::Handle;

const MAX_BACKOFF: Duration = Duration::from_secs(300);

pub(crate) fn spawn(
    host: String,
    port: u16,
    handle: Handle,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut backoff = backoff::ExponentialBackoffBuilder::new()
            .with_initial_interval(Duration::from_secs(5))
            .with_max_interval(MAX_BACKOFF)
            .with_max_elapsed_time(None)
            .build();
        loop {
            let address = format!("{host}:{port}");
            match follow(&address, &handle).await {
                Ok(()) => tracing::warn!("GPS: {address} closed the feed"),
                Err(e) => tracing::warn!("GPS: {address}: {e}"),
            }
            let wait = backoff.next_backoff().unwrap_or(MAX_BACKOFF);
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = cancel.cancelled() => break,
            }
        }
    })
}

async fn follow(address: &str, handle: &Handle) -> std::io::Result<()> {
    let gps = tokio::net::TcpStream::connect(address).await?;
    let mut lines = tokio::io::AsyncBufReadExt::lines(tokio::io::BufReader::new(gps));
    while let Some(line) = lines.next_line().await? {
        if let Some(fix) = aprsd::gps::fix(&line)
            && handle.fix(fix).await.is_err()
        {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use crate::task::Command;

    #[tokio::test]
    #[ignore = "uaprsd-abe: the GPS feed reads NMEA lines over TCP and reports each fix"]
    async fn each_fix_on_the_feed_reaches_the_task() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let (mut gps, _) = listener.accept().await.unwrap();
            gps.write_all(
                b"$GPGSV,3,1,11,03,03,111,00,04,15,270,00,06,01,010,00,13,06,292,00*74\r\n\
                  garbage\r\n\
                  $GPRMC,123520,A,4736.000,N,12218.000,W,070.0,090.0,150127,,,A*65\r\n",
            )
            .await
            .unwrap();
        });
        let (tx, mut commands) = tokio::sync::mpsc::channel(4);
        super::follow(&address, &crate::task::handle(tx)).await.unwrap();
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
}
