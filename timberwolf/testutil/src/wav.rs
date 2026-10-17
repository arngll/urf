// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use super::*;

    fn stereo_track() -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 9600,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(file.path(), spec).unwrap();
        for sample in [16384i16, -32768, 0, 32767, -8192, 1, 4096, 2] {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        file
    }

    #[test]
    fn a_track_is_its_first_channel_scaled_to_one_at_its_sample_rate() {
        let file = stereo_track();
        let track = Track::open(file.path()).unwrap();
        assert_eq!(track.sample_rate(), 9600.0);
        assert_eq!(track.samples().unwrap(), [0.5, 0.0, -0.25, 0.125]);
    }

    #[test]
    fn a_track_is_read_in_chunks_of_the_asked_length_the_last_shorter() {
        let file = stereo_track();
        let chunks: Vec<Vec<f32>> =
            Track::open(file.path()).unwrap().chunks(3).collect::<Result<_, _>>().unwrap();
        assert_eq!(chunks, [vec![0.5, 0.0, -0.25], vec![0.125]]);
    }

    #[test]
    fn a_track_that_is_not_16_bit_pcm_is_refused() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        hound::WavWriter::create(file.path(), spec).unwrap().finalize().unwrap();
        assert_eq!(
            Track::open(file.path()).unwrap_err().to_string(),
            "expected 16-bit PCM WAV with at least one channel"
        );
    }
}
