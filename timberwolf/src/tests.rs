// SPDX-License-Identifier: ISC

use std::time::Duration;

use twaudio::backend::{AudioInput, AudioOutput, BackendError, Channels, DeviceInfo, StreamConfig};

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Opened {
    Output(String, StreamConfig),
    Input(String, StreamConfig),
}

#[derive(Default)]
struct SoundCard(Mutex<Vec<Opened>>);

struct Idle;

impl AudioOutput for Idle {
    fn write(&mut self, buf: &[f32]) -> usize {
        buf.len()
    }

    fn unplayed(&self) -> Duration {
        Duration::ZERO
    }
}

impl AudioInput for Idle {
    fn read(&mut self, _: &mut [f32]) -> usize {
        0
    }
}

impl AudioBackend for SoundCard {
    fn open_input(
        &self,
        device: &str,
        config: &StreamConfig,
    ) -> Result<Box<dyn AudioInput>, BackendError> {
        self.0.lock().unwrap().push(Opened::Input(device.to_owned(), *config));
        Ok(Box::new(Idle))
    }

    fn open_output(
        &self,
        device: &str,
        config: &StreamConfig,
    ) -> Result<Box<dyn AudioOutput>, BackendError> {
        self.0.lock().unwrap().push(Opened::Output(device.to_owned(), *config));
        Ok(Box::new(Idle))
    }

    fn list_devices(&self) -> Vec<DeviceInfo> {
        Vec::new()
    }
}

fn opened_for(modulations: &str) -> Vec<Opened> {
    let config = DaemonConfig::parse(&format!(
        r#"
        server {{
            listen {{
                unix "/run/timberwolf/modem.sock"
            }}
        }}
        channel "uhf" {{
            device "hw:1,0"
            sample-rate 48000
            modulation {{
                {modulations}
            }}
            framing "hdlc"
        }}
        "#
    ))
    .unwrap();
    let card = SoundCard::default();
    open_audio(&card, &config.channels[0]).unwrap();
    card.0.into_inner().unwrap()
}

fn both_opened_as(channels: Channels) -> Vec<Opened> {
    let stream = StreamConfig { sample_rate: 48000, channels };
    vec![Opened::Output("hw:1,0".to_owned(), stream), Opened::Input("hw:1,0".to_owned(), stream)]
}

#[test]
fn psk_with_direct_baseband_opens_a_stereo_output_and_input() {
    let opened = opened_for("qpsk {\n symbol-rate 16000\n baseband \"direct\"\n }");
    assert_eq!(opened, both_opened_as(Channels::Stereo));
}

#[test]
fn afsk_beside_psk_with_direct_baseband_opens_a_stereo_output_and_input() {
    let opened = opened_for("afsk1200\n oqpsk {\n symbol-rate 16000\n baseband \"direct\"\n }");
    assert_eq!(opened, both_opened_as(Channels::Stereo));
}

#[test]
fn psk_on_a_carrier_opens_a_mono_output_and_input() {
    let opened = opened_for("qpsk {\n symbol-rate 1200\n baseband \"carrier\" 1700\n }");
    assert_eq!(opened, both_opened_as(Channels::Mono));
}
