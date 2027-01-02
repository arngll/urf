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
            sample_rate 48000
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
    let opened = opened_for("qpsk {\n symbol_rate 16000\n baseband \"direct\"\n }");
    assert_eq!(opened, both_opened_as(Channels::Stereo));
}

#[test]
fn afsk_beside_psk_with_direct_baseband_opens_a_stereo_output_and_input() {
    let opened = opened_for("afsk1200\n oqpsk {\n symbol_rate 16000\n baseband \"direct\"\n }");
    assert_eq!(opened, both_opened_as(Channels::Stereo));
}

#[test]
fn psk_on_a_carrier_opens_a_mono_output_and_input() {
    let opened = opened_for("qpsk {\n symbol_rate 1200\n baseband \"carrier\" 1700\n }");
    assert_eq!(opened, both_opened_as(Channels::Mono));
}

struct MutedCard;

impl AudioBackend for MutedCard {
    fn check_recording(&self) -> Result<(), BackendError> {
        Err(BackendError::RecordingMuted)
    }

    fn open_input(&self, _: &str, _: &StreamConfig) -> Result<Box<dyn AudioInput>, BackendError> {
        panic!("a muted card was opened for recording");
    }

    fn open_output(&self, _: &str, _: &StreamConfig) -> Result<Box<dyn AudioOutput>, BackendError> {
        panic!("a card whose recording is muted was opened for playing");
    }

    fn list_devices(&self) -> Vec<DeviceInfo> {
        Vec::new()
    }
}

#[test]
fn a_channel_opens_no_card_while_recording_is_muted_and_says_which_setting_to_change() {
    let config = DaemonConfig::parse(
        r#"
        server {
            listen {
                unix "/run/timberwolf/modem.sock"
            }
        }
        channel "2m" {
            device "default"
            sample_rate 48000
            modulation { afsk1200 }
            framing "hdlc"
        }
        "#,
    )
    .unwrap();
    assert_eq!(
        open_audio(&MutedCard, &config.channels[0]).err().unwrap().to_string(),
        "channel '2m': recording is muted on this system, so the channel would always seem \
         clear; set kern.audio.record=1 in /etc/sysctl.conf"
    );
}

fn server_with_missing_certificates(client_ca: Option<&str>) -> config::ServerConfig {
    config::ServerConfig {
        listen: vec![tcp(), unix()],
        tls: Some(TlsConfig {
            cert: "/nonexistent/server.crt".into(),
            key: "/nonexistent/server.key".into(),
            client_ca: client_ca.map(Into::into),
        }),
        telemetry: false,
    }
}

fn tcp() -> ListenAddr {
    ListenAddr::Tcp { host: "127.0.0.1".to_owned(), port: 8001 }
}

fn unix() -> ListenAddr {
    ListenAddr::Unix("/run/timberwolf/modem.sock".into())
}

fn router_for(server: &config::ServerConfig, address: &ListenAddr) -> Result<(), String> {
    let (frame_tx, _) = broadcast::channel(1);
    build_router(frame_tx, Arc::new(ChannelMap::new()), server.tls_for(address))
        .map(drop)
        .map_err(|e| format!("{e:#}"))
}

#[test]
fn a_tcp_listener_has_the_address_of_its_host_and_its_port() {
    let address = SocketAddr::from(([127, 0, 0, 1], 8001));
    assert_eq!(listen_of(&tcp()).unwrap(), urf::listen::Listen::Tcp(address));
}

#[test]
fn a_tls_block_applies_to_a_tcp_listener() {
    assert_eq!(
        router_for(&server_with_missing_certificates(None), &tcp()),
        Err("reading TLS cert: /nonexistent/server.crt: No such file or directory (os error 2)"
            .to_owned())
    );
}

#[test]
fn a_unix_listener_beside_a_tls_block_is_served_without_tls() {
    let server = server_with_missing_certificates(Some("/nonexistent/ca.crt"));
    assert_eq!(router_for(&server, &unix()), Ok(()));
}

fn ptt_refusal(line: &str, port: &str) -> String {
    let config = DaemonConfig::parse(&format!(
        r#"
        server {{
            listen {{
                unix "/run/timberwolf/modem.sock"
            }}
        }}
        channel "vhf" {{
            device "hw:1,0"
            sample_rate 48000
            modulation {{ afsk1200 }}
            framing "hdlc"
            ptt {{
                {line} "{port}"
            }}
        }}
        "#
    ))
    .unwrap();
    format!("{:#}", ptt_for(&config.channels[0]).err().unwrap())
}

#[test]
fn a_ptt_port_that_cannot_be_opened_is_refused_with_the_systems_reason() {
    for (line, name) in [("serial_rts", "RTS"), ("serial_dtr", "DTR")] {
        assert_eq!(
            ptt_refusal(line, "/nonexistent/ttyVHF0"),
            format!(
                "channel 'vhf': {name} PTT: opening serial port for PTT: /nonexistent/ttyVHF0: \
                 No such file or directory (os error 2)"
            )
        );
    }
}

#[test]
fn a_ptt_port_whose_line_cannot_be_set_is_refused_with_the_systems_reason() {
    for (line, name) in [("serial_rts", "RTS"), ("serial_dtr", "DTR")] {
        let without_modem_lines = tempfile::NamedTempFile::new().unwrap();
        assert_eq!(
            ptt_refusal(line, without_modem_lines.path().to_str().unwrap()),
            format!(
                "channel 'vhf': {name} PTT: clearing RTS and DTR: \
                 Inappropriate ioctl for device (os error 25)"
            )
        );
    }
}
