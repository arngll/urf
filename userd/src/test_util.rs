// SPDX-License-Identifier: ISC

use tokio::net::UnixStream;
use tokio_stream::StreamExt;
use userd_client::sessions::Sessions;

pub fn sessions() -> Sessions {
    let (ours, theirs) = UnixStream::pair().expect("a socket pair");
    let incoming = tokio_stream::once(Ok::<_, std::io::Error>(ours)).chain(tokio_stream::pending());
    tokio::spawn(crate::router().serve_with_incoming(incoming));
    Sessions::over(urf::dial::over(theirs))
}
