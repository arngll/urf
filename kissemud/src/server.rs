// SPDX-License-Identifier: ISC

//! The event loop of an emulated TNC.
//!
//! The loop opens a PTY, feeds the bytes read from it to the TNC2 or
//! WA8DED state machine, and carries out the resulting actions (connect,
//! disconnect, send data) through packetd.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::time::Duration;

use tokio::io::unix::AsyncFd;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::{StreamExt, StreamMap};
use tracing::{debug, error, info, trace, warn};
use urf::monitor;

use crate::config::{Mode, Port};
use crate::packetd::{self, Circuit, Event, Outstanding, Paclen, Uplink};
use crate::pty::{PtyConfig, open_pty};
use crate::tnc::{Action, FrontEnd};
use crate::{hostmode, tnc2};

const NO_PROGRAM_POLL: Duration = Duration::from_millis(200);
const COMMAND_PAUSE: Duration = Duration::from_secs(1);
const QUEUE: usize = 64;

/// Start the TNC emulator for a given configuration.
///
/// Returns `Ok(())` after spawning the event loop as a background task, or
/// at once if the TNC is disabled.  Returns `Err` if the PTY could not be
/// opened.
pub(crate) fn start_tnc_emulator(
    config: &Port,
    packetd: &urf::dial::Address,
) -> Result<(), std::io::Error> {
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
    let packetd = packetd.clone();
    tokio::spawn(async move {
        if let Err(e) = tnc_emu_loop(master, config, packetd).await {
            error!("TNC emulator exited: {e}");
        }
    });

    Ok(())
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("cannot reach packetd: {0}")]
    Packetd(#[from] packetd::Error),
}

/// Main async event loop for a TNC emulator instance.
async fn tnc_emu_loop(
    master: OwnedFd,
    config: Port,
    address: urf::dial::Address,
) -> Result<(), Error> {
    // SAFETY: `master` is an open `OwnedFd` that we give to the `AsyncFd`, so
    // it stays open as long as the `AsyncFd` does and always names the same
    // terminal.
    let pty = unsafe { AsyncFd::register(master) }.map_err(std::io::Error::from)?;
    let client = packetd::dial(&address).await;
    let (hearing, mut heard) = mpsc::channel(QUEUE);
    let (placing, mut placed) = mpsc::channel(4);
    let mut emulator = Emulator {
        pty,
        session: match config.mode {
            Mode::Tnc2 => Box::new(tnc2::Session::new(config.id, config.streams)),
            Mode::Wa8ded => Box::new(hostmode::Session::new(config.id, config.streams)),
        },
        port: config.port.clone(),
        client,
        paclen: None,
        hearing,
        monitoring: None,
        placing,
        uplinks: HashMap::new(),
        events: StreamMap::new(),
    };

    let greeting = emulator.session.greeting();
    emulator.dispatch(greeting).await?;

    let mut read_buf = [0u8; 512];
    let pause = tokio::time::sleep(COMMAND_PAUSE);
    tokio::pin!(pause);
    let mut awaiting_pause = false;

    loop {
        tokio::select! {
            readable = emulator.pty.readable() => {
                let mut guard = readable?;
                match guard.try_io(|inner| {
                    Ok(rustix::io::read(inner.get_ref(), &mut read_buf)?)
                }) {
                    Ok(Ok(0)) => {
                        info!("TNC emulator: PTY closed");
                        break;
                    }
                    Ok(Ok(n)) => {
                        trace!("TNC emulator: {n} bytes from the program: {:?}", String::from_utf8_lossy(&read_buf[..n]));
                        pause.as_mut().reset(tokio::time::Instant::now() + COMMAND_PAUSE);
                        awaiting_pause = true;
                        let actions = emulator.session.process_input(&read_buf[..n]);
                        emulator.dispatch(actions).await?;
                    }
                    Ok(Err(e)) if e.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {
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

            () = &mut pause, if awaiting_pause => {
                awaiting_pause = false;
                let actions = emulator.session.on_pause();
                emulator.dispatch(actions).await?;
            }

            Some((stream, call)) = placed.recv() => {
                let actions = emulator.call_ended(stream, call);
                emulator.dispatch(actions).await?;
            }

            Some(frame) = heard.recv() => {
                let actions = emulator.session.on_monitored(&frame);
                emulator.dispatch(actions).await?;
            }

            Some((stream, event)) = emulator.events.next(), if !emulator.events.is_empty() => {
                let actions = emulator.link_event(stream, event);
                emulator.dispatch(actions).await?;
            }
        }
    }

    Ok(())
}

struct Emulator {
    pty: AsyncFd<OwnedFd>,
    session: Box<dyn FrontEnd>,
    port: String,
    client: packetd::Client,
    paclen: Option<Paclen>,
    hearing: mpsc::Sender<urf::monitor::Frame>,
    placing: mpsc::Sender<(u8, Result<Circuit, packetd::Error>)>,
    monitoring: Option<tokio::task::JoinHandle<()>>,
    uplinks: HashMap<u8, Uplink>,
    events: StreamMap<u8, ReceiverStream<Event>>,
}

impl Emulator {
    async fn monitor(&mut self) -> Result<(), Error> {
        if self.monitoring.as_ref().is_some_and(|monitoring| !monitoring.is_finished()) {
            let actions = self.session.on_monitoring();
            return Box::pin(self.dispatch(actions)).await;
        }
        let mut frames = match packetd::monitor(&self.client, &self.port).await {
            Ok(frames) => frames,
            Err(e) => {
                warn!("TNC emulator cannot monitor: {e}");
                let actions = self.session.on_monitor_failed(&e.to_string());
                return Box::pin(self.dispatch(actions)).await;
            }
        };
        let hearing = self.hearing.clone();
        self.monitoring = Some(tokio::spawn(async move {
            while let Some(event) = frames.next().await {
                if let monitor::wire::Event::Observed(observed) = event
                    && let monitor::wire::Frame::Ax25(seen) = observed.frame
                    && hearing.send(seen.frame).await.is_err()
                {
                    break;
                }
            }
        }));
        let actions = self.session.on_monitoring();
        Box::pin(self.dispatch(actions)).await
    }

    fn call_ended(&mut self, stream: u8, call: Result<Circuit, packetd::Error>) -> Vec<Action> {
        match call {
            Ok(circuit) => {
                info!("TNC emu: stream {stream} connected to {}", circuit.remote);
                self.uplinks.insert(stream, circuit.up);
                self.events.insert(stream, circuit.events);
                self.session.on_connected(stream)
            }
            Err(e) => {
                info!("TNC emu: stream {stream}: the call failed: {e}");
                self.session.on_connect_failed(stream, &e)
            }
        }
    }

    fn link_event(&mut self, stream: u8, event: Event) -> Vec<Action> {
        match event {
            Event::Data(data) => self.session.on_data_received(stream, &data),
            Event::Reset(reset) => {
                info!("TNC stream {stream}: link reset {reset}");
                self.session.on_reset(stream)
            }
            Event::Lost(why) => {
                info!("TNC stream {stream}: data lost, {why}");
                self.session.on_lost(stream)
            }
            Event::Closed(why) => {
                info!("TNC stream {stream}: closed: {why}");
                self.uplinks.remove(&stream);
                self.events.remove(&stream);
                self.session.on_disconnected(stream)
            }
        }
    }

    async fn outstanding(&self, stream: u8) -> Outstanding {
        let Some(up) = self.uplinks.get(&stream) else { return Outstanding::default() };
        up.outstanding().await.unwrap_or_else(|e| {
            warn!("TNC stream {stream}: packetd does not say what is outstanding: {e}");
            Outstanding::default()
        })
    }

    /// Carry out the actions produced by the state machine.
    async fn dispatch(&mut self, actions: Vec<Action>) -> Result<(), Error> {
        for action in actions {
            match action {
                Action::Output(data) => {
                    self.pty_write(&data).await?;
                }
                Action::Connect { stream, path, user } => {
                    debug!("TNC emu: stream {stream} connecting to {path}");
                    let client = self.client.clone();
                    let port = self.port.clone();
                    let placing = self.placing.clone();
                    let paclen = self.paclen;
                    tokio::spawn(async move {
                        let call = packetd::call(&client, &port, user, &path, paclen).await;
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
                Action::Outstanding { stream } => {
                    let outstanding = self.outstanding(stream).await;
                    let actions = self.session.on_outstanding(stream, outstanding);
                    Box::pin(self.dispatch(actions)).await?;
                }
                Action::Paclen(paclen) => self.paclen = Some(paclen),
                Action::Monitor(true) => self.monitor().await?,
                Action::Monitor(false) => {
                    if let Some(monitoring) = self.monitoring.take() {
                        monitoring.abort();
                    }
                }
                Action::Unproto { src, path, data } => {
                    let actions =
                        match packetd::send_ui(&self.client, &self.port, src, &path, &data).await {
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
                rustix::io::write(inner.get_ref(), &data[written..]).map_err(std::io::Error::from)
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
