// SPDX-License-Identifier: ISC

use std::time::Duration;

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::handle::Handle;

const MAX_BACKOFF: Duration = Duration::from_secs(300);

pub(crate) fn spawn(
    host: String,
    port: u16,
    handle: Handle,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let address = format!("{host}:{port}");
        let backoff = urf::retry::Backoff::spread(Duration::from_secs(5), MAX_BACKOFF);
        let what = format!("GPS: {address}");
        let mut redial = urf::retry::Redial::new(backoff, &cancel, &what);
        while let Some(gps) = redial.connected(|| tokio::net::TcpStream::connect(&address)).await {
            match follow(gps, &handle).await {
                Ok(()) => tracing::warn!("GPS: {address} closed the feed"),
                Err(e) => tracing::warn!("GPS: {address}: {e}"),
            }
        }
    })
}

async fn follow(gps: tokio::net::TcpStream, handle: &Handle) -> std::io::Result<()> {
    let mut lines = tokio::io::AsyncBufReadExt::split(tokio::io::BufReader::new(gps), b'\n');
    while let Some(line) = lines.next_segment().await? {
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
    use tokio::io::AsyncWriteExt;

    use crate::handle::{Command, Handle};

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
        super::follow(gps, &Handle::new(tx, None)).await.unwrap();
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
