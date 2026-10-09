// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn recent_frames_forget_the_oldest_past_their_capacity() {
    let mut recent = RecentFrames::new(2);
    assert!(recent.insert(1));
    assert!(recent.insert(2));
    assert!(!recent.insert(1));
    assert!(recent.insert(3));
    assert!(!recent.insert(2));
    assert!(!recent.insert(3));
    assert!(recent.insert(1));
    assert!(recent.insert(2));
}

#[test]
fn a_path_of_its_own_is_a_power_detector_on_1200_and_2200_hz() {
    let path = config::AfskPathConfig {
        pre_emphasis: true,
        dc_block: true,
        agc: false,
        window: 1.5,
        phase_correction: 0.25,
    };
    assert_eq!(
        afsk_paths_to_specs(&[path], 48000.0),
        vec![PathSpec {
            cond: CondSpec {
                dc_block: true,
                agc: false,
                pre_emphasis: true,
            },
            corr: CorrSpec {
                window_len: 12,
                mark_hz: 1200,
                space_hz: 2200,
            },
            disc: DiscSpec {
                detector: Detector::Power,
                space_gain: 1.0,
                lowpass: false,
            },
            timing: TimingSpec {
                phase_correction: 0.25,
                interpolate: false,
            },
        }]
    );
}

#[test]
fn a_framing_or_modulation_of_no_known_kind_is_named_unknown() {
    assert_eq!(framing_name(modem_api::Framing::Unknown), "Unknown");
    assert_eq!(modulation_name(modem_api::Modulation::Unknown), "Unknown");
}

fn heard(timestamp_ns: i64, sig_rms: f64, noise_rms: f64) -> Heard {
    Heard {
        modulation: config::Modulation::Afsk1200,
        proto_mod: modem_api::Modulation::Afsk1200,
        sig_rms,
        noise_rms,
        timestamp_ns,
    }
}

fn emitter() -> (
    FrameEmitter,
    broadcast::Receiver<modem_api::Frame>,
    Arc<Mutex<ChannelTelemetry>>,
) {
    let (frame_tx, frame_rx) = broadcast::channel(16);
    let telemetry = Arc::new(Mutex::new(ChannelTelemetry::new()));
    let emitter = FrameEmitter::new("emit-test".into(), frame_tx, telemetry.clone());
    (emitter, frame_rx, telemetry)
}

#[test]
fn a_frame_reports_its_signal_against_the_noise_and_its_corrections() {
    let (mut emitter, mut frame_rx, _) = emitter();
    emitter.emit(
        modem_api::Framing::Fx25,
        Bytes::from_static(b"one"),
        3,
        heard(1_000, 10.0, 1.0),
    );
    assert_eq!(
        frame_rx.try_recv().unwrap(),
        modem_api::Frame {
            channel: "emit-test".into(),
            framing: modem_api::Framing::Fx25.into(),
            modulation: modem_api::Modulation::Afsk1200.into(),
            payload: Bytes::from_static(b"one"),
            signal: Some(modem_api::SignalReport {
                level: 10.0,
                noise_floor: 1.0,
                snr_db: 20.0,
                rs_corrections: 3,
            }),
            timestamp_ns: 1_000,
        }
    );
}

#[test]
fn a_frame_heard_with_no_noise_floor_reports_no_snr() {
    let (mut emitter, mut frame_rx, _) = emitter();
    emitter.emit(
        modem_api::Framing::Hdlc,
        Bytes::from_static(b"one"),
        0,
        heard(1_000, 0.5, 0.0),
    );
    let signal = frame_rx.try_recv().unwrap().signal.unwrap();
    assert_eq!((signal.snr_db, signal.rs_corrections), (0.0, 0));
}

#[test]
fn a_different_frame_within_50_ms_of_the_last_is_a_collision_and_a_copy_is_not_emitted() {
    let (mut emitter, mut frame_rx, telemetry) = emitter();
    for (payload, at_ms) in [(&b"one"[..], 1), (b"one", 2), (b"two", 30), (b"three", 130)] {
        emitter.emit(
            modem_api::Framing::Hdlc,
            Bytes::from_static(payload),
            0,
            heard(at_ms * 1_000_000, 1.0, 1.0),
        );
    }
    let mut payloads = Vec::new();
    while let Ok(frame) = frame_rx.try_recv() {
        payloads.push(frame.payload.to_vec());
    }
    assert_eq!(
        payloads,
        vec![b"one".to_vec(), b"two".to_vec(), b"three".to_vec()]
    );
    assert_eq!(telemetry.lock().unwrap().collisions, 1);
}
