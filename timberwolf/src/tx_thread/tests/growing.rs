// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::sync::{Mutex, mpsc};

use tokio::sync::oneshot;

use super::burst::{FIRST, SECOND, afsk, on_afsk};
use super::*;
use twmodem::psk::coding::Code;

const HDLC: config::Framing = config::Framing::Hdlc;

const fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Radio {
    Keyed,
    Unkeyed,
}

struct Air {
    elapsed: Duration,
    samples_per_sec: f64,
    sounding_until: Duration,
    crawling: bool,
    keyings: Vec<Vec<f32>>,
    arrivals: VecDeque<(Duration, TxRequest)>,
    queue: Option<mpsc::Sender<TxRequest>>,
    waiting: VecDeque<oneshot::Receiver<TxResult>>,
    answers: Vec<(Radio, TxResult)>,
}

impl Air {
    fn queue_arrivals(&mut self) {
        while let Some((_, request)) =
            self.arrivals.pop_front_if(|(arrives, _)| *arrives <= self.elapsed)
        {
            self.queue.as_ref().unwrap().send(request).unwrap();
        }
        if self.arrivals.is_empty() {
            self.queue = None;
        }
    }

    fn note_answers(&mut self, radio: Radio) {
        while let Some(answer) =
            self.waiting.front_mut().and_then(|response| response.try_recv().ok())
        {
            self.waiting.pop_front();
            self.answers.push((radio, answer));
        }
    }
}

type Shared = Arc<Mutex<Air>>;

struct AirClock {
    start: Instant,
    air: Shared,
}

impl Clock for AirClock {
    fn now(&self) -> Instant {
        self.start + self.air.lock().unwrap().elapsed
    }

    fn sleep(&mut self, duration: Duration) {
        let mut air = self.air.lock().unwrap();
        air.elapsed += duration;
        air.queue_arrivals();
    }
}

struct AirCard(Shared);

impl AudioOutput for AirCard {
    fn write(&mut self, buf: &[f32]) -> usize {
        let mut air = self.0.lock().unwrap();
        let silent = air.elapsed.saturating_sub(air.sounding_until);
        let gap = (silent.as_secs_f64() * air.samples_per_sec) as usize;
        let playing = Duration::from_secs_f64(buf.len() as f64 / air.samples_per_sec);
        air.sounding_until = air.sounding_until.max(air.elapsed) + playing;
        let keying = air.keyings.last_mut().unwrap();
        keying.extend(std::iter::repeat_n(0.0, gap));
        keying.extend_from_slice(buf);
        buf.len()
    }

    fn unplayed(&self) -> Duration {
        let air = self.0.lock().unwrap();
        if air.crawling {
            Duration::from_secs(10).saturating_sub(air.elapsed / 2)
        } else {
            air.sounding_until.saturating_sub(air.elapsed)
        }
    }
}

struct AirRadio(Shared);

impl Ptt for AirRadio {
    fn key(&mut self) -> anyhow::Result<()> {
        let mut air = self.0.lock().unwrap();
        air.note_answers(Radio::Unkeyed);
        air.sounding_until = air.elapsed;
        air.keyings.push(Vec::new());
        Ok(())
    }

    fn unkey(&mut self) -> anyhow::Result<()> {
        let mut air = self.0.lock().unwrap();
        air.note_answers(Radio::Keyed);
        air.crawling = false;
        Ok(())
    }
}

struct Heard {
    keyings: Vec<Vec<f32>>,
    answers: Vec<(Radio, TxResult)>,
}

struct Arrival<'a> {
    at: Duration,
    payload: &'a [u8],
    framing: config::Framing,
}

impl<'a> Arrival<'a> {
    fn hdlc(at: Duration, payload: &'a [u8]) -> Self {
        Self { at, payload, framing: HDLC }
    }
}

fn transmit(channel: &Transmitting, arrivals: &[(Duration, &[u8])]) -> Heard {
    let arrivals: Vec<Arrival> =
        arrivals.iter().map(|&(at, payload)| Arrival::hdlc(at, payload)).collect();
    transmit_on(channel, &arrivals, false)
}

fn transmit_on(channel: &Transmitting, arrivals: &[Arrival], crawling: bool) -> Heard {
    let (sender, receiver) = mpsc::channel();
    let modulation = channel.modulations[0].modulation_type();
    let mut waiting = VecDeque::new();
    let arrivals = arrivals
        .iter()
        .map(|arrival| {
            let (reply, response) = oneshot::channel();
            waiting.push_back(response);
            let payload = bytes::Bytes::copy_from_slice(arrival.payload);
            (
                arrival.at,
                TxRequest {
                    payload,
                    framing: arrival.framing,
                    modulation,
                    skip_persistence: false,
                    deadline: None,
                    reply,
                },
            )
        })
        .collect();
    let stream = channel.stream;
    let mut air = Air {
        elapsed: Duration::ZERO,
        samples_per_sec: f64::from(stream.sample_rate) * f64::from(stream.channels.count()),
        sounding_until: Duration::ZERO,
        crawling,
        keyings: Vec::new(),
        arrivals,
        queue: Some(sender),
        waiting,
        answers: Vec::new(),
    };
    air.queue_arrivals();
    let air = Arc::new(Mutex::new(air));
    let mut transmitter = on_a_clear_channel(AirCard(air.clone()));
    transmitter.clock = Box::new(AirClock { start: Instant::now(), air: air.clone() });
    transmitter.ptt = Box::new(AirRadio(air.clone()));
    run_tx(channel, transmitter, &receiver);

    let mut air = Arc::try_unwrap(air).ok().unwrap().into_inner().unwrap();
    air.note_answers(Radio::Unkeyed);
    Heard { keyings: air.keyings, answers: air.answers }
}

fn burst_bits(channel: &Transmitting, frames: &[&[u8]]) -> Vec<bool> {
    burst_bits_in(HDLC, channel, frames)
}

fn burst_bits_in(framing: config::Framing, channel: &Transmitting, frames: &[&[u8]]) -> Vec<bool> {
    let air = channel.modulations[0].modem();
    let frames: Vec<Vec<bool>> = frames
        .iter()
        .map(|payload| framing::frame(payload, framing, channel.il2p_fec_level_bit).unwrap())
        .collect();
    framing::burst(
        &framing::preamble(framing, air, channel.tx_delay),
        &frames,
        &framing::tail(framing, air, channel.tx_tail),
    )
}

fn accepted_once_unkeyed(frames: usize) -> Vec<(Radio, TxResult)> {
    vec![(Radio::Unkeyed, TxResult::Accepted); frames]
}

#[test]
fn a_frame_queued_during_the_preamble_goes_out_in_the_same_keying() {
    let channel = on_afsk(config::FecLevelBit::Clear);
    let heard = transmit(&channel, &[(ms(0), FIRST), (ms(100), SECOND)]);
    assert_eq!(heard.keyings, [afsk().burst(&burst_bits(&channel, &[FIRST, SECOND]), HDLC)]);
    assert_eq!(heard.answers, accepted_once_unkeyed(2));
}

#[test]
fn a_frame_queued_while_the_first_frame_plays_goes_out_in_the_same_keying() {
    let channel = on_afsk(config::FecLevelBit::Clear);
    let heard = transmit(&channel, &[(ms(0), FIRST), (ms(300), SECOND)]);
    assert_eq!(heard.keyings, [afsk().burst(&burst_bits(&channel, &[FIRST, SECOND]), HDLC)]);
    assert_eq!(heard.answers, accepted_once_unkeyed(2));
}

#[test]
fn a_frame_queued_while_the_second_frame_plays_goes_out_in_the_same_keying() {
    let channel = on_afsk(config::FecLevelBit::Clear);
    let heard = transmit(&channel, &[(ms(0), FIRST), (ms(300), SECOND), (ms(450), FIRST)]);
    let whole = afsk().burst(&burst_bits(&channel, &[FIRST, SECOND, FIRST]), HDLC);
    assert_eq!(heard.keyings, [whole]);
    assert_eq!(heard.answers, accepted_once_unkeyed(3));
}

#[test]
fn a_frame_queued_once_the_tail_has_begun_waits_for_the_next_keying() {
    let channel = on_afsk(config::FecLevelBit::Clear);
    let heard = transmit(&channel, &[(ms(0), FIRST), (ms(360), SECOND)]);
    let mut encoder = afsk();
    let expected =
        [FIRST, SECOND].map(|frame| encoder.burst(&burst_bits(&channel, &[frame]), HDLC));
    assert_eq!(heard.keyings, expected);
    assert_eq!(heard.answers, accepted_once_unkeyed(2));
}

#[test]
fn a_frame_queued_during_the_preamble_waits_if_it_would_pass_the_transmission_limit() {
    waits_if_it_would_pass_the_transmission_limit(ms(100));
}

#[test]
fn a_frame_queued_while_the_first_plays_waits_if_it_would_pass_the_transmission_limit() {
    waits_if_it_would_pass_the_transmission_limit(ms(1000));
}

fn waits_if_it_would_pass_the_transmission_limit(queued_at: Duration) {
    let channel = on_afsk(config::FecLevelBit::Clear);
    let long = [0u8; 590];
    let heard = transmit(&channel, &[(ms(0), &long), (queued_at, &long), (queued_at, FIRST)]);
    let mut encoder = afsk();
    let expected = [&[&long[..]][..], &[&long[..], FIRST]]
        .map(|frames| encoder.burst(&burst_bits(&channel, frames), HDLC));
    assert_eq!(heard.keyings, expected);
    assert_eq!(heard.answers, accepted_once_unkeyed(3));
}

#[test]
fn a_frame_in_another_framing_queued_while_the_first_plays_ends_the_burst_and_keeps_its_place() {
    let channel = on_afsk(config::FecLevelBit::Clear);
    let il2p = config::Framing::Il2p(config::TrailingCrc::Present);
    let arrivals = [
        Arrival::hdlc(ms(0), FIRST),
        Arrival { at: ms(300), payload: SECOND, framing: il2p },
        Arrival::hdlc(ms(300), FIRST),
    ];
    let heard = transmit_on(&channel, &arrivals, false);
    let mut encoder = afsk();
    let expected = [(HDLC, FIRST), (il2p, SECOND), (HDLC, FIRST)].map(|(framing, frame)| {
        encoder.burst(&burst_bits_in(framing, &channel, &[frame]), framing)
    });
    assert_eq!(heard.keyings, expected);
    assert_eq!(heard.answers, accepted_once_unkeyed(3));
}

fn psk(symbol_rate: f32, fec: Code, baseband: IqMode) -> config::PskConfig {
    config::PskConfig { symbol_rate, rrc_alpha: 0.25, fec, baseband }
}

fn on(modulation: ModulationConfig, tx_delay: Duration) -> Transmitting {
    Transmitting {
        channel_id: "growing-test".into(),
        stream: stream_for(&modulation),
        modulations: vec![modulation],
        tx_delay: Some(tx_delay),
        tx_tail: None,
        il2p_fec_level_bit: config::FecLevelBit::Clear,
    }
}

fn encoder(channel: &Transmitting) -> TxEncoder {
    build_encoders(&channel.modulations, channel.stream)
        .remove(&channel.modulations[0].modulation_type())
        .unwrap()
}

#[test]
fn a_burst_that_grows_in_its_preamble_sounds_like_one_that_was_queued_whole() {
    sounds_like_a_burst_queued_whole(FIRST, ms(100));
}

#[test]
fn a_burst_that_grows_while_its_first_frame_plays_sounds_like_one_that_was_queued_whole() {
    let first = [&FIRST[..16], &[b'x'; 200]].concat();
    let bits = framing::frame(&first, HDLC, config::FecLevelBit::Clear).unwrap();
    assert_eq!(bits.len() % 2, 1);
    sounds_like_a_burst_queued_whole(&first, ms(350));
}

fn sounds_like_a_burst_queued_whole(first: &[u8], second_queued_at: Duration) {
    let carrier = IqMode::Carrier { carrier_hz: 1700.0 };
    let modulations = [
        ModulationConfig::G3ruh9600,
        ModulationConfig::Qpsk(psk(1600.0, Code::None, IqMode::Direct)),
        ModulationConfig::Qpsk(psk(1600.0, Code::ViterbiK7, IqMode::Direct)),
        ModulationConfig::Qpsk(psk(1600.0, Code::LdpcTc512, IqMode::Direct)),
        ModulationConfig::Oqpsk(psk(1200.0, Code::ViterbiK7, carrier)),
    ];
    for modulation in modulations {
        let channel = on(modulation, ms(300));
        let heard = transmit(&channel, &[(ms(0), first), (second_queued_at, SECOND)]);
        let whole = encoder(&channel).burst(&burst_bits(&channel, &[first, SECOND]), HDLC);
        assert!(heard.keyings == [whole], "{:?}", channel.modulations);
        assert_eq!(heard.answers, accepted_once_unkeyed(2));
    }
}

#[test]
fn a_keying_cut_off_in_its_preamble_leaves_nothing_in_the_next() {
    let ldpc = psk(1600.0, Code::LdpcTc512, IqMode::Direct);
    let channel = on(ModulationConfig::Qpsk(ldpc), ms(300));
    let arrivals = [Arrival::hdlc(ms(0), FIRST), Arrival::hdlc(ms(0), SECOND)];
    let heard = transmit_on(&channel, &arrivals, true);
    assert_eq!(heard.keyings.len(), 2);
    let alone = encoder(&channel).burst(&burst_bits(&channel, &[SECOND]), HDLC);
    assert!(heard.keyings[1] == alone);
    let cut_off = "transmission limit of 5s reached before the frame had played";
    assert_eq!(
        heard.answers,
        [(Radio::Unkeyed, TxResult::Error(cut_off.into())), (Radio::Unkeyed, TxResult::Accepted)]
    );
}
