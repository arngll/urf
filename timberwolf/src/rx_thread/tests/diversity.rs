// SPDX-License-Identifier: ISC

use super::air::{FRAME, on_air};
use super::*;
use twaudio::iq_adapter::IqMode;

fn one_path_of_its_own() -> config::ModulationConfig {
    config::ModulationConfig::Afsk1200(vec![config::AfskPathConfig {
        pre_emphasis: false,
        dc_block: false,
        agc: false,
        window: 1.0,
        phase_correction: 0.1,
    }])
}

fn heard(modulations: &[config::ModulationConfig], samples: &[f32]) -> Vec<Vec<u8>> {
    received_by_all(MONO, modulations, &[config::Framing::Hdlc], samples, CHUNK_SIZE)
        .into_iter()
        .map(|frame| frame.payload.to_vec())
        .collect()
}

#[test]
fn a_channel_that_lists_afsk1200_twice_reports_a_transmission_once() {
    let default_paths = config::ModulationConfig::Afsk1200(vec![]);
    let samples = on_air(&default_paths, IqMode::Direct);
    let listed = [default_paths, one_path_of_its_own()];
    assert_eq!(heard(&listed[..1], &samples), [FRAME.to_vec()]);
    assert_eq!(heard(&listed[1..], &samples), [FRAME.to_vec()]);
    assert_eq!(heard(&listed, &samples), [FRAME.to_vec()]);
}

#[test]
fn a_channel_that_lists_afsk1200_twice_reports_a_frame_sent_twice_twice() {
    let default_paths = config::ModulationConfig::Afsk1200(vec![]);
    let once = on_air(&default_paths, IqMode::Direct);
    let samples = [once.clone(), vec![0.0; 4800], once].concat();
    let listed = [default_paths, one_path_of_its_own()];
    assert_eq!(heard(&listed, &samples), [FRAME.to_vec(), FRAME.to_vec()]);
}
