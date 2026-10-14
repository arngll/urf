// SPDX-License-Identifier: ISC

//! TNC emulator server — PTY read loop and node integration.
//!
//! Opens a PTY, feeds bytes to the TNC2 state machine,
//! and routes resulting actions (connect/disconnect/data) through
//! the node's shared state to the packet node.  Portable across
//! Unix platforms (Linux, FreeBSD, OpenBSD, DragonFly).

use std::collections::HashMap;
use std::time::Duration;

use packet_api::packet_client::PacketClient;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::{StreamExt, StreamMap};
use tonic::transport::Channel;
use tracing::{debug, error, info, trace, warn};
use urf::retry::Backoff;
use urf::types::station;

use crate::config::{Mode, Port};
use crate::engine::Paclen;
use crate::engine::{self, Circuit, Event, Uplink};
use crate::monitor;
use crate::pty::{PtyConfig, open_pty};
use crate::tnc::{Action, FrontEnd};
use crate::{hostmode, tnc2};

const NO_PROGRAM_POLL: Duration = Duration::from_millis(200);
const QUEUE: usize = 64;
const FIRST_RETRY: Duration = Duration::from_millis(100);
const LONGEST_RETRY: Duration = Duration::from_secs(30);

/// Start the TNC emulator for a given configuration.
///
/// Opens a PTY, wraps its master fd in `AsyncFd`, and runs an event loop
/// that bridges the TNC2 state machine to the packet node via the circuit mux.
///
/// Returns `Ok(())` after spawning the background task, or `Err` if the PTY
/// could not be opened.
pub(crate) fn start_tnc_emulator(config: &Port, engine: &str) -> Result<(), std::io::Error> {
    if !config.enabled {
        return Ok(());
    }

    let pty_config = PtyConfig { symlink_path: config.pty_path.clone() };
    let master = open_pty(&pty_config)?;

    info!(
        "TNC emulator started: pty={}, streams={}, call={}, mode={:?}",
        config.pty_path.display(),
        config.streams,
        config.id,
        config.mode,
    );

    let config = config.clone();
    let engine = engine.to_owned();
    tokio::spawn(async move {
        if let Err(e) = tnc_emu_loop(master, config, engine).await {
            error!("TNC emulator exited: {e}");
        }
    });

    Ok(())
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("cannot reach the engine: {0}")]
    Engine(#[from] tonic::transport::Error),
}

/// The task answering calls at the TNC's callsign.
struct Answering {
    stop: oneshot::Sender<()>,
    taking: tokio::task::JoinHandle<()>,
}

impl Answering {
    /// Stop answering, and close the listener the task holds.
    async fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.taking.await;
    }
}

/// Listen at `id` and take every call that arrives, handing each to
/// the emulator's loop.
fn answer_as(
    client: PacketClient<Channel>,
    engine: &str,
    port: &str,
    id: station::Id,
    arrivals: mpsc::Sender<Circuit>,
    paclen: watch::Receiver<Option<Paclen>>,
) -> Answering {
    let (stop, stopped) = oneshot::channel();
    let taker =
        Taker { client, engine: engine.to_owned(), port: port.to_owned(), id, arrivals, paclen };
    Answering { stop, taking: tokio::spawn(taker.run(stopped)) }
}

struct Taker {
    client: PacketClient<Channel>,
    engine: String,
    port: String,
    id: station::Id,
    arrivals: mpsc::Sender<Circuit>,
    paclen: watch::Receiver<Option<Paclen>>,
}

enum Over {
    Stopped,
    Failed,
}

impl Taker {
    async fn run(mut self, mut stopped: oneshot::Receiver<()>) {
        let mut wait = Backoff::doubling(FIRST_RETRY, LONGEST_RETRY);
        while let Over::Failed = self.answer(&mut wait, &mut stopped).await {
            tokio::select! {
                () = tokio::time::sleep(wait.wait()) => {}
                _ = &mut stopped => return,
            }
        }
    }

    async fn answer(&mut self, wait: &mut Backoff, stopped: &mut oneshot::Receiver<()>) -> Over {
        let listener = match engine::listen(&mut self.client, &self.port, &self.id).await {
            Ok(listener) => listener,
            Err(e) => {
                warn!("TNC emulator cannot answer calls to {}: {e}", self.id);
                return Over::Failed;
            }
        };
        info!("TNC emulator answers calls to {} through {}", self.id, self.engine);
        let over = tokio::select! {
            over = self.take(listener, wait) => over,
            _ = stopped => Over::Stopped,
        };
        engine::close_listener(&mut self.client, listener).await;
        over
    }

    async fn take(&self, listener: u64, wait: &mut Backoff) -> Over {
        let mut taker = self.client.clone();
        loop {
            let paclen = *self.paclen.borrow();
            match engine::accept(&mut taker, listener, paclen).await {
                Ok(circuit) => {
                    wait.reset();
                    if self.arrivals.send(circuit).await.is_err() {
                        return Over::Stopped;
                    }
                }
                Err(e) => {
                    debug!("TNC emulator: no more calls at listener {listener}: {e}");
                    return Over::Failed;
                }
            }
        }
    }
}

/// Main async event loop for a TNC emulator instance.
async fn tnc_emu_loop(
    master: nix::pty::PtyMaster,
    config: Port,
    engine: String,
) -> Result<(), Error> {
    let pty = AsyncFd::with_interest(master, Interest::READABLE | Interest::WRITABLE)?;
    let client = engine::dial(&engine).await?;
    let (arriving, mut arrivals) = mpsc::channel(4);
    let (hearing, mut heard) = mpsc::channel(QUEUE);
    let (placing, mut placed) = mpsc::channel(4);
    let mut emulator = Emulator {
        pty,
        session: match config.mode {
            Mode::Tnc2 => Box::new(tnc2::Session::new(config.id, config.streams)),
            Mode::Wa8ded => Box::new(hostmode::Session::new(config.id, config.streams)),
        },
        engine,
        port: config.port.clone(),
        client,
        arriving,
        answering: None,
        paclen: watch::channel(None).0,
        hearing,
        monitoring: None,
        placing,
        my_id: config.id,
        uplinks: HashMap::new(),
        events: StreamMap::new(),
    };

    let greeting = emulator.session.greeting();
    emulator.dispatch(greeting).await?;
    emulator.answer_as(&config.id).await;

    let mut read_buf = [0u8; 512];

    loop {
        tokio::select! {
            readable = emulator.pty.readable() => {
                let mut guard = readable?;
                match guard.try_io(|inner| {
                    nix::unistd::read(inner.get_ref(), &mut read_buf).map_err(std::io::Error::from)
                }) {
                    Ok(Ok(0)) => {
                        info!("TNC emulator: PTY closed");
                        break;
                    }
                    Ok(Ok(n)) => {
                        trace!("TNC emulator: {n} bytes from the program: {:?}", String::from_utf8_lossy(&read_buf[..n]));
                        let actions = emulator.session.process_input(&read_buf[..n]);
                        emulator.dispatch(actions).await?;
                    }
                    Ok(Err(e)) if e.raw_os_error() == Some(nix::errno::Errno::EIO as i32) => {
                        trace!("TNC emulator: no program at the TNC");
                        tokio::time::sleep(NO_PROGRAM_POLL).await;
                    }
                    Ok(Err(e)) => {
                        debug!("TNC emulator: read error: {e}");
                        break;
                    }
                    Err(_would_block) => {}
                }
            }

            Some(circuit) = arrivals.recv() => {
                let remote = circuit.remote;
                match emulator.session.on_incoming(remote) {
                    Some((stream, actions)) => {
                        info!("TNC emu: {remote} connected on stream {stream}");
                        emulator.take(stream, circuit);
                        emulator.dispatch(actions).await?;
                    }
                    None => {
                        info!("TNC emu: {remote} refused, every stream is up");
                        circuit.up.disconnect().await;
                    }
                }
            }

            Some((stream, call)) = placed.recv() => {
                let actions = match call {
                    Ok(circuit) => {
                        info!("TNC emu: stream {stream} connected to {}", circuit.remote);
                        emulator.take(stream, circuit);
                        emulator.session.on_connected(stream)
                    }
                    Err(e) => {
                        info!("TNC emu: stream {stream}: the call failed: {e}");
                        emulator.session.on_connect_failed(stream, &e)
                    }
                };
                emulator.dispatch(actions).await?;
            }

            Some(raw) = heard.recv() => {
                match monitor::Frame::heard(&raw) {
                    Ok(frame) => {
                        let actions = emulator.session.on_monitored(&frame);
                        emulator.dispatch(actions).await?;
                    }
                    Err(e) => debug!("TNC emulator: a monitored frame it cannot read: {e}"),
                }
            }

            Some((stream, event)) = emulator.events.next(), if !emulator.events.is_empty() => {
                let actions = match event {
                    Event::Data(data) => emulator.session.on_data_received(stream, &data),
                    Event::Outstanding(outstanding) => {
                        emulator.session.on_outstanding(stream, outstanding)
                    }
                    Event::Reset(reset) => {
                        info!("TNC stream {stream}: link reset {reset}");
                        emulator.session.on_reset(stream)
                    }
                    Event::Lost(why) => {
                        info!("TNC stream {stream}: data lost, {why}");
                        emulator.session.on_lost(stream)
                    }
                    Event::Closed(why) => {
                        info!("TNC stream {stream}: closed: {why}");
                        emulator.uplinks.remove(&stream);
                        emulator.events.remove(&stream);
                        emulator.session.on_disconnected(stream)
                    }
                };
                emulator.dispatch(actions).await?;
            }
        }
    }

    Ok(())
}

struct Emulator {
    pty: AsyncFd<nix::pty::PtyMaster>,
    session: Box<dyn FrontEnd>,
    engine: String,
    port: String,
    client: PacketClient<Channel>,
    arriving: mpsc::Sender<Circuit>,
    answering: Option<Answering>,
    paclen: watch::Sender<Option<Paclen>>,
    hearing: mpsc::Sender<packet_api::MonitoredFrame>,
    placing: mpsc::Sender<(u8, Result<Circuit, engine::Error>)>,
    monitoring: Option<tokio::task::JoinHandle<()>>,
    my_id: station::Id,
    uplinks: HashMap<u8, Uplink>,
    events: StreamMap<u8, ReceiverStream<Event>>,
}

impl Emulator {
    async fn answer_as(&mut self, id: &station::Id) {
        if let Some(answering) = self.answering.take() {
            answering.stop().await;
        }
        self.my_id = *id;
        self.answering = Some(answer_as(
            self.client.clone(),
            &self.engine,
            &self.port,
            *id,
            self.arriving.clone(),
            self.paclen.subscribe(),
        ));
    }

    async fn monitor(&mut self) -> Result<(), Error> {
        if self.monitoring.as_ref().is_some_and(|monitoring| !monitoring.is_finished()) {
            let actions = self.session.on_monitoring();
            return Box::pin(self.dispatch(actions)).await;
        }
        let mut frames = match engine::monitor(&mut self.client, &self.port).await {
            Ok(frames) => frames,
            Err(e) => {
                warn!("TNC emulator cannot monitor: {e}");
                let actions = self.session.on_monitor_failed(&e.to_string());
                return Box::pin(self.dispatch(actions)).await;
            }
        };
        let hearing = self.hearing.clone();
        self.monitoring = Some(tokio::spawn(async move {
            loop {
                match frames.message().await {
                    Ok(Some(packet_api::Event {
                        event: Some(packet_api::event::Event::Frame(f)),
                    })) => {
                        if hearing.send(f).await.is_err() {
                            break;
                        }
                    }
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => break,
                }
            }
        }));
        let actions = self.session.on_monitoring();
        Box::pin(self.dispatch(actions)).await
    }

    fn take(&mut self, stream: u8, circuit: Circuit) {
        self.uplinks.insert(stream, circuit.up);
        self.events.insert(stream, circuit.events);
    }

    /// Dispatch TNC actions produced by the state machine.
    async fn dispatch(&mut self, actions: Vec<Action>) -> Result<(), Error> {
        for action in actions {
            match action {
                Action::Output(data) => {
                    self.pty_write(&data).await?;
                }
                Action::Connect { stream, path, user } => {
                    debug!("TNC emu: stream {stream} connecting to {path}");
                    let mut client = self.client.clone();
                    let port = self.port.clone();
                    let placing = self.placing.clone();
                    let paclen = *self.paclen.borrow();
                    tokio::spawn(async move {
                        let call = engine::call(&mut client, &port, &user, &path, paclen).await;
                        let _ = placing.send((stream, call)).await;
                    });
                }
                Action::Disconnect { stream } => {
                    self.events.remove(&stream);
                    if let Some(up) = self.uplinks.remove(&stream) {
                        up.disconnect().await;
                    }
                }
                Action::SendData { stream, data } => {
                    if let Some(up) = self.uplinks.get(&stream) {
                        up.send(data).await;
                    }
                }
                Action::AnswerAs(id) => self.answer_as(&id).await,
                Action::Paclen(paclen) => {
                    self.paclen.send_replace(Some(paclen));
                }
                Action::Monitor(true) => self.monitor().await?,
                Action::Monitor(false) => {
                    if let Some(monitoring) = self.monitoring.take() {
                        monitoring.abort();
                    }
                }
                Action::Unproto { src, path, data } => {
                    let actions =
                        match engine::send_ui(&mut self.client, &self.port, &src, &path, &data)
                            .await
                        {
                            Ok(()) => self.session.on_unproto_sent(),
                            Err(e) => {
                                warn!("TNC emulator cannot send UNPROTO: {e}");
                                self.session.on_unproto_failed(&e.to_string())
                            }
                        };
                    Box::pin(self.dispatch(actions)).await?;
                }
            }
        }
        Ok(())
    }

    async fn pty_write(&self, data: &[u8]) -> Result<(), Error> {
        let mut written = 0;
        while written < data.len() {
            let mut guard = self.pty.writable().await?;
            match guard.try_io(|inner| {
                nix::unistd::write(inner.get_ref(), &data[written..]).map_err(std::io::Error::from)
            }) {
                Ok(wrote) => written += wrote?,
                Err(_would_block) => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
