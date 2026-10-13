//! Per-channel TX thread.
//!
//! Owns the audio output, PTT, and all TX encoders for a channel's
//! configured modulations.  Receives TxRequests, selects the matching
//! encoder, L2 encodes, modulates, waits for a clear channel, keys PTT,
//! writes audio, and replies.
//! Design: [channel-access](/docs/timberwolf/design/channel-access.md)

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use twaudio::backend::AudioOutput;
use twaudio::iq_adapter::{IqAdapter, IqMode};
use twmodem::channel::{Signal, Tx};

use crate::channel_access::{Access, Duplex, Slot, contend};
use crate::config::{self, Modulation, ModulationConfig};
use crate::ptt::Ptt;
use crate::sync::AtomicBool;
use crate::tx::{TxRequest, TxResult};
use twmodem::framing;

/// RAII guard that unkeys PTT on drop. Ensures the transmitter is never
/// left keyed regardless of how the scope exits (return, break, panic).
struct PttGuard<'a> {
    ptt: &'a mut dyn crate::ptt::Ptt,
    ptt_active: &'a Arc<AtomicBool>,
    dcd_muted: &'a Arc<AtomicBool>,
    channel_id: &'a str,
}

impl Drop for PttGuard<'_> {
    fn drop(&mut self) {
        // Report PTT off before the radio unkeys, so that no reader of
        // the flag sees it on for a released radio.
        self.ptt_active.store(false, Ordering::Release);
        match self.ptt.unkey() {
            Ok(()) => self.dcd_muted.store(false, Ordering::Release),
            Err(e) => {
                // The radio may still be keyed: report it on again.
                self.ptt_active.store(true, Ordering::Release);
                tracing::error!(channel = %self.channel_id, error = %e, "PTT guard: failed to unkey — radio may be stuck keyed");
            }
        }
    }
}

struct TxEncoder {
    modulator: Tx,
    iq_adapter: IqAdapter,
}

impl TxEncoder {
    fn audio(&mut self, signal: Signal) -> Vec<f32> {
        match signal {
            Signal::Real(samples) => samples,
            Signal::Iq(samples) => {
                let mut real = vec![0.0; samples.len() * 2];
                let len = self.iq_adapter.from_iq(&samples, &mut real);
                real.truncate(len);
                real
            }
        }
    }

    fn burst(&mut self, bits: &[bool], framing: config::Framing) -> Vec<f32> {
        let signal = self.modulator.burst(bits, framing);
        self.audio(signal)
    }

    #[cfg(test)]
    fn encode(&mut self, bits: &[bool]) -> Vec<f32> {
        let signal = self.modulator.modulate(bits, config::Framing::Hdlc);
        self.audio(signal)
    }
}

fn build_encoders(
    modulations: &[ModulationConfig],
    sample_rate: f32,
) -> HashMap<Modulation, TxEncoder> {
    modulations
        .iter()
        .map(|modulation| {
            let iq_mode = match modulation {
                ModulationConfig::Qpsk(psk) | ModulationConfig::Oqpsk(psk) => match psk.baseband {
                    config::BasebandMode::Direct => IqMode::Direct,
                    config::BasebandMode::Carrier { carrier_hz } => IqMode::Carrier { carrier_hz },
                },
                _ => IqMode::Direct,
            };
            (
                modulation.modulation_type(),
                TxEncoder {
                    modulator: Tx::new(modulation.modem(), sample_rate),
                    iq_adapter: IqAdapter::new(iq_mode, sample_rate),
                },
            )
        })
        .collect()
}

/// What a channel transmits with: how it is modulated, at what rate,
/// and how long it keys up around a frame.
pub struct Transmitting {
    pub channel_id: String,
    pub modulations: Vec<ModulationConfig>,
    pub sample_rate: u32,
    pub tx_delay: Option<std::time::Duration>,
    pub tx_tail: Option<std::time::Duration>,
}

/// The longest PTT stays keyed for one transmission: AX.25 2.2's T107,
/// the anti-hogging limit, which gives no value.
const ANTI_HOGGING_LIMIT: Duration = Duration::from_secs(5);

/// The time, and a way to let it pass, for the TX thread.
pub trait Clock: Send {
    fn now(&self) -> Instant;
    fn sleep(&mut self, duration: Duration);
}

/// The host's clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// What a channel keys and plays through, and how it contends for the
/// air to do so.
pub struct Transmitter {
    pub access: Access,
    pub dcd: Arc<AtomicBool>,
    pub dcd_muted: Arc<AtomicBool>,
    pub clock: Box<dyn Clock>,
    pub draw: Box<dyn FnMut() -> u8 + Send>,
    pub audio: Box<dyn AudioOutput>,
    pub ptt: Box<dyn Ptt>,
    pub ptt_active: Arc<AtomicBool>,
}

impl Transmitter {
    /// A transmitter on the host's clock, drawing at random.
    pub fn new(
        access: Access,
        dcd: Arc<AtomicBool>,
        dcd_muted: Arc<AtomicBool>,
        audio: Box<dyn AudioOutput>,
        ptt: Box<dyn Ptt>,
        ptt_active: Arc<AtomicBool>,
    ) -> Self {
        let mut rng = fastrand::Rng::new();
        Self {
            access,
            dcd,
            dcd_muted,
            clock: Box::new(SystemClock),
            draw: Box::new(move || rng.u8(..)),
            audio,
            ptt,
            ptt_active,
        }
    }

    fn wait_for_clear_channel(&mut self) {
        if self.access.duplex == Duplex::Full {
            return;
        }
        while contend(
            self.dcd.load(Ordering::Relaxed),
            (self.draw)(),
            self.access.persistence,
        ) == Slot::Defer
        {
            self.clock.sleep(self.access.slot_time);
        }
    }

    /// Key, play `samples`, and unkey once they have played.
    fn play(&mut self, samples: &[f32], channel_id: &str) -> TxResult {
        self.dcd_muted.store(true, Ordering::Release);
        if let Err(e) = self.ptt.key() {
            self.dcd_muted.store(false, Ordering::Release);
            return TxResult::Error(format!("PTT key: {}", e));
        }
        // Release: a reader that sees PTT on sees the radio keyed.
        self.ptt_active.store(true, Ordering::Release);
        let _guard = PttGuard {
            ptt: self.ptt.as_mut(),
            ptt_active: &self.ptt_active,
            dcd_muted: &self.dcd_muted,
            channel_id,
        };

        let deadline = self.clock.now() + ANTI_HOGGING_LIMIT;
        let written = write(self.audio.as_mut(), self.clock.as_mut(), samples, deadline);
        let played = wait_until_played(self.audio.as_ref(), self.clock.as_mut(), deadline);
        if written && played {
            return TxResult::Accepted;
        }
        let error = format!(
            "transmission limit of {:?} reached before the frame had played",
            ANTI_HOGGING_LIMIT
        );
        tracing::error!(channel = %channel_id, "{}", error);
        TxResult::Error(error)
    }
}

fn write(
    audio: &mut dyn AudioOutput,
    clock: &mut dyn Clock,
    samples: &[f32],
    deadline: Instant,
) -> bool {
    let mut offset = 0;
    while offset < samples.len() {
        if clock.now() > deadline {
            return false;
        }
        let written = audio.write(&samples[offset..]);
        if written == 0 {
            clock.sleep(Duration::from_millis(1));
        }
        offset += written;
    }
    true
}

fn wait_until_played(audio: &dyn AudioOutput, clock: &mut dyn Clock, deadline: Instant) -> bool {
    loop {
        let left = audio.unplayed();
        if left.is_zero() {
            return true;
        }
        let remaining = deadline.saturating_duration_since(clock.now());
        if remaining.is_zero() {
            return false;
        }
        clock.sleep(left.min(remaining));
    }
}

/// The frames one keying sends: all in its first request's modulation
/// and framing, and together within the transmission limit.
struct Burst {
    modulation: Modulation,
    framing: config::Framing,
    air: twmodem::channel::Modulation,
    preamble: Vec<bool>,
    tail: Vec<bool>,
    frames: Vec<Vec<bool>>,
    replies: Vec<tokio::sync::oneshot::Sender<TxResult>>,
}

impl Burst {
    /// Begin a burst with `request`, or answer it with why it cannot go.
    fn begin(request: TxRequest, channel: &Transmitting) -> Option<Self> {
        let Some(modulation) = channel
            .modulations
            .iter()
            .find(|m| m.modulation_type() == request.modulation)
        else {
            let supported: Vec<Modulation> = channel
                .modulations
                .iter()
                .map(|m| m.modulation_type())
                .collect();
            let _ = request.reply.send(TxResult::Error(format!(
                "modulation {:?} not configured on channel '{}' (available: {:?})",
                request.modulation, channel.channel_id, supported,
            )));
            return None;
        };
        let air = modulation.modem();
        let mut burst = Self {
            modulation: request.modulation,
            framing: request.framing,
            air,
            preamble: framing::preamble(request.framing, air, channel.tx_delay),
            tail: framing::tail(request.framing, air, channel.tx_tail),
            frames: Vec::new(),
            replies: Vec::new(),
        };
        match burst.take(request) {
            None if !burst.frames.is_empty() => Some(burst),
            None => None,
            Some(request) => {
                let _ = request.reply.send(TxResult::Error(format!(
                    "frame is longer than the {:?} transmission limit",
                    ANTI_HOGGING_LIMIT
                )));
                None
            }
        }
    }

    /// Take every queued request that joins the burst, and return the
    /// first that does not.
    fn gather(&mut self, rx: &std::sync::mpsc::Receiver<TxRequest>) -> Option<TxRequest> {
        while let Ok(request) = rx.try_recv() {
            if let Some(next) = self.take(request) {
                return Some(next);
            }
        }
        None
    }

    /// Add `request`'s frame, answer it if it cannot be encoded, or
    /// return it if it belongs to another keying.
    fn take(&mut self, request: TxRequest) -> Option<TxRequest> {
        if (request.modulation, request.framing) != (self.modulation, self.framing) {
            return Some(request);
        }
        let frame = match framing::frame(&request.payload, self.framing) {
            Ok(frame) => frame,
            Err(error) => {
                let _ = request.reply.send(TxResult::Error(error));
                return None;
            }
        };
        if !self.fits(&frame) {
            return Some(request);
        }
        self.frames.push(frame);
        self.replies.push(request.reply);
        None
    }

    fn fits(&self, frame: &[bool]) -> bool {
        let bits = self.preamble.len()
            + self.frames.iter().map(Vec::len).sum::<usize>()
            + frame.len()
            + self.tail.len();
        self.air.airtime(bits.next_multiple_of(8)) <= ANTI_HOGGING_LIMIT
    }

    fn bits(&self) -> Vec<bool> {
        framing::burst(&self.preamble, &self.frames, &self.tail)
    }

    fn answer(self, result: TxResult) {
        for reply in self.replies {
            let _ = reply.send(result.clone());
        }
    }
}

/// Run the TX thread for one channel.
///
/// Blocks forever, processing TX requests from the mpsc receiver.
/// Returns when the sender is dropped (shutdown).
pub fn run_tx(
    channel: Transmitting,
    mut transmitter: Transmitter,
    rx: std::sync::mpsc::Receiver<TxRequest>,
) {
    let mut encoders = build_encoders(&channel.modulations, channel.sample_rate as f32);
    let mut next = None;
    while let Some(request) = next.take().or_else(|| rx.recv().ok()) {
        let Some(mut burst) = Burst::begin(request, &channel) else {
            continue;
        };
        transmitter.wait_for_clear_channel();
        next = burst.gather(&rx);
        let samples = encoders
            .get_mut(&burst.modulation)
            .expect("every configured modulation has an encoder")
            .burst(&burst.bits(), burst.framing);
        burst.answer(transmitter.play(&samples, &channel.channel_id));
    }

    tracing::debug!(channel = %channel.channel_id, "TX thread exiting");
}

#[cfg(all(test, timberwolf_loom))]
mod loom_models;

#[cfg(test)]
mod tests {
    mod burst;
    mod drain;
    mod dsss;
    mod keying;
    mod ldpc;
    mod legacy;
    mod oqpsk;

    use super::*;

    fn on_a_clear_channel(audio: impl AudioOutput) -> Transmitter {
        Transmitter {
            access: Access::default(),
            dcd: Arc::new(AtomicBool::new(false)),
            dcd_muted: Arc::new(AtomicBool::new(false)),
            clock: Box::new(SystemClock),
            draw: Box::new(|| 0),
            audio: Box::new(audio),
            ptt: Box::new(crate::ptt::NoOpPtt),
            ptt_active: Arc::new(AtomicBool::new(false)),
        }
    }
}
