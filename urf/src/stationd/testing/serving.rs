// SPDX-License-Identifier: ISC

use std::os::unix::net::{UnixListener, UnixStream};
use std::thread::JoinHandle;

use rustix::event::{PollFd, PollFlags};
use tokio::runtime::Runtime;
use tokio::sync::oneshot;
use tokio_stream::wrappers::UnixListenerStream;
use tonic::transport::Channel;
use tonic::transport::server::Router;
use tonic::{Code, Status};

async fn serve_over(socket: UnixStream, router: Router) {
    let socket = tokio::net::UnixStream::from_std(socket).expect("a tokio socket");
    let incoming = tokio_stream::once(Ok::<_, std::io::Error>(socket));
    let _ = router.serve_with_incoming(incoming).await;
}

pub fn on_this_runtime(router: Router) -> UnixStream {
    let (ours, theirs) = UnixStream::pair().expect("a socket pair");
    over(ours, router);
    theirs
}

pub fn over(socket: UnixStream, router: Router) {
    socket.set_nonblocking(true).expect("a nonblocking socket");
    tokio::spawn(serve_over(socket, router));
}

pub fn over_a_pair(name: &str, router: impl FnOnce() -> Router + Send + 'static) -> UnixStream {
    let (ours, theirs) = UnixStream::pair().expect("a socket pair");
    let watched = ours.try_clone().expect("a second descriptor for the socket");
    ours.set_nonblocking(true).expect("a nonblocking socket");
    on_a_thread(name, async move {
        serve_over(ours, router()).await;
        let _ = tokio::task::spawn_blocking(move || until_hung_up(&watched)).await;
    });
    theirs
}

fn until_hung_up(socket: &UnixStream) {
    let mut watched = [PollFd::new(socket, PollFlags::RDHUP)];
    while rustix::event::poll(&mut watched, None) == Err(rustix::io::Errno::INTR) {}
}

fn on_a_thread(name: &str, serving: impl Future<Output = ()> + Send + 'static) -> JoinHandle<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime for the service");
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || runtime.block_on(serving))
        .expect("a thread for the service")
}

pub struct Raw {
    pub runtime: Runtime,
    pub channel: Channel,
}

pub fn raw(socket: UnixStream) -> Raw {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime for the calls");
    let channel = runtime.block_on(async {
        socket.set_nonblocking(true).expect("a nonblocking socket");
        crate::dial::over(tokio::net::UnixStream::from_std(socket).expect("a tokio socket"))
    });
    Raw { runtime, channel }
}

pub fn refused<T: std::fmt::Debug>(reply: Result<T, Status>) -> String {
    let status = reply.expect_err("a refusal");
    assert_eq!(status.code(), Code::InvalidArgument, "{status:?}");
    status.message().to_owned()
}

pub struct Listening {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Listening {
    pub fn on(
        name: &str,
        listener: UnixListener,
        router: impl FnOnce() -> Router + Send + 'static,
    ) -> Self {
        listener.set_nonblocking(true).expect("a nonblocking listener");
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = on_a_thread(name, async move {
            let listener = tokio::net::UnixListener::from_std(listener).expect("a tokio listener");
            let serving = router().serve_with_incoming(UnixListenerStream::new(listener));
            tokio::select! {
                _ = serving => {}
                _ = stopped => {}
            }
        });
        Self { stop: Some(stop), thread: Some(thread) }
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
