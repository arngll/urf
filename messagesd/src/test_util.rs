// SPDX-License-Identifier: ISC

use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::thread::JoinHandle;

use messagesd_client::delivery::{Accepted, Taking};
use messagesd_client::{Client, message};
use rustix::event::{PollFd, PollFlags};
use tokio::sync::oneshot;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::UnixListenerStream;
use urf::test_util::{NOW, test_call};
use urf::types::station;

use crate::store::Stores;

pub mod bbs;

pub struct Served {
    pub client: Client,
    pub stores: Stores,
}

pub fn served() -> Served {
    served_at(&test_call())
}

pub fn served_at(bbs: &station::Id) -> Served {
    served_in(Path::new(":memory:"), bbs)
}

pub fn served_in(storage: &Path, bbs: &station::Id) -> Served {
    let stores = Stores::open(storage, bbs).expect("the stores");
    let client = Client::over(serve(stores.clone())).expect("a client over the socket");
    Served { client, stores }
}

pub fn socket() -> UnixStream {
    serve(Stores::open(Path::new(":memory:"), &test_call()).expect("stores in memory"))
}

fn serve(stores: Stores) -> UnixStream {
    let (ours, theirs) = UnixStream::pair().expect("a socket pair");
    let watched = ours.try_clone().expect("a second descriptor for the socket");
    ours.set_nonblocking(true).expect("a nonblocking socket");
    on_a_thread(async move {
        let ours = tokio::net::UnixStream::from_std(ours).expect("a tokio socket");
        let incoming =
            tokio_stream::once(Ok::<_, std::io::Error>(ours)).chain(tokio_stream::pending());
        let serving = crate::router(stores).serve_with_incoming(incoming);
        tokio::select! {
            _ = serving => {}
            _ = tokio::task::spawn_blocking(move || until_hung_up(&watched)) => {}
        }
    });
    theirs
}

fn until_hung_up(socket: &UnixStream) {
    let mut watched = [PollFd::new(socket, PollFlags::RDHUP)];
    while rustix::event::poll(&mut watched, None) == Err(rustix::io::Errno::INTR) {}
}

fn on_a_thread(serving: impl Future<Output = ()> + Send + 'static) -> JoinHandle<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime for messagesd");
    std::thread::Builder::new()
        .name("messagesd".to_owned())
        .spawn(move || runtime.block_on(serving))
        .expect("a thread for messagesd")
}

pub struct Listening {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Listening {
    pub fn on(listener: UnixListener, storage: &Path) -> Self {
        let stores = Stores::open(storage, &test_call()).expect("stores in the directory");
        listener.set_nonblocking(true).expect("a nonblocking listener");
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = on_a_thread(async move {
            let listener = tokio::net::UnixListener::from_std(listener).expect("a tokio listener");
            let serving =
                crate::router(stores).serve_with_incoming(UnixListenerStream::new(listener));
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

pub struct TestStation {
    pub station: urf::test_util::TestStation,
    pub messagesd: Client,
    pub store: Stores,
}

impl std::ops::Deref for TestStation {
    type Target = urf::test_util::TestStation;

    fn deref(&self) -> &Self::Target {
        &self.station
    }
}

pub fn spawn_station() -> (TestStation, tokio_util::sync::CancellationToken) {
    spawn_station_with_config(urf::test_util::test_config())
}

pub fn spawn_station_with_config(
    config: urf::config::Config,
) -> (TestStation, tokio_util::sync::CancellationToken) {
    let (station, shutdown) = urf::test_util::spawn_station_with_config(config);
    let Served { client, stores } = served_at(&station.my_id);
    (TestStation { station, messagesd: client, store: stores }, shutdown)
}

pub fn stored(
    messages: &message::Handle,
    delivery: urf::mail::Delivery,
) -> Result<urf::types::message::Id, urf::mail::forward::Rejection> {
    let taking = Taking {
        store: messages,
        filters: &urf::config::MailFilterConfig::default(),
        sysop: &urf::mail::sysop::Address::Mailbox,
    };
    taking.accept(delivery, None, NOW).map(Accepted::id)
}

pub fn forward_for(messages: &message::Handle) -> urf::mail::forward::Handle {
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let messages = messages.clone();
    tokio::spawn(async move {
        while let Some(command) = rx.recv().await {
            match command {
                urf::mail::forward::Command::ReceiveMessage { delivery, reply } => {
                    let _ = reply.send(stored(&messages, delivery));
                }
                urf::mail::forward::Command::RoutePending { reply } => {
                    let _ = reply.send(0);
                }
                _ => {}
            }
        }
    });
    urf::mail::forward::Handle::new(tx)
}
