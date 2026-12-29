// SPDX-License-Identifier: ISC

use bytes::BytesMut;
use futures_util::StreamExt;
use nectar::event::TelnetEvent;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::codec::Decoder;

use crate::codec;

fn events(chunks: &[&[u8]]) -> Vec<String> {
    let mut decode = codec::Decode::default();
    let mut buf = BytesMut::new();
    let mut said = Vec::new();
    for chunk in chunks {
        buf.extend_from_slice(chunk);
        while let Some(event) = decode.decode(&mut buf).expect("decoding never fails") {
            said.push(format!("{event:?}"));
        }
    }
    said
}

pub fn telnet(data: &[u8]) {
    let split = data.first().map_or(0, |&at| usize::from(at)).min(data.len());
    assert_eq!(events(&[data]), events(&[&data[..split], &data[split..]]));
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
    runtime.block_on(async {
        let (server, client) = tokio::io::duplex(1 << 16);
        let (mut from_server, mut to_server) = tokio::io::split(client);
        let mut telnet = codec::TelnetStream::new(server, None);
        if telnet.negotiate().await.is_err() {
            return;
        }
        to_server.write_all(data).await.expect("the duplex holds the input");
        to_server.shutdown().await.expect("the duplex shuts down");
        drop(to_server);
        let drain = async {
            let mut sink = Vec::new();
            let _ = from_server.read_to_end(&mut sink).await;
        };
        let session = async {
            for turn in 0usize.. {
                let read = if turn % 2 == 0 {
                    telnet.read_line().await
                } else {
                    telnet.read_password().await
                };
                if read.is_err() {
                    break;
                }
            }
            while let Some(Ok(event)) = telnet.reader.next().await {
                if !matches!(event, TelnetEvent::Character(_))
                    && telnet.answer(&event).await.is_err()
                {
                    break;
                }
            }
            drop(telnet);
        };
        tokio::join!(drain, session);
    });
}
