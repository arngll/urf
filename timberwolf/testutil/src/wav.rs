// SPDX-License-Identifier: ISC

use std::error::Error;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use hound::WavReader;

pub struct Track {
    reader: WavReader<BufReader<File>>,
}

impl Track {
    pub fn open(path: &Path) -> Result<Self, Box<dyn Error>> {
        let reader = WavReader::open(path)?;
        let spec = reader.spec();
        if spec.bits_per_sample != 16
            || spec.sample_format != hound::SampleFormat::Int
            || spec.channels == 0
        {
            return Err("expected 16-bit PCM WAV with at least one channel".into());
        }
        Ok(Self { reader })
    }

    pub fn sample_rate(&self) -> f32 {
        self.reader.spec().sample_rate as f32
    }

    pub fn chunks(mut self, len: usize) -> impl Iterator<Item = Result<Vec<f32>, Box<dyn Error>>> {
        std::iter::from_fn(move || self.chunk(len).transpose())
    }

    pub fn samples(self) -> Result<Vec<f32>, Box<dyn Error>> {
        let mut samples = Vec::new();
        for chunk in self.chunks(1 << 20) {
            samples.extend(chunk?);
        }
        Ok(samples)
    }

    fn chunk(&mut self, len: usize) -> Result<Option<Vec<f32>>, Box<dyn Error>> {
        let channels = usize::from(self.reader.spec().channels);
        let interleaved: Vec<i16> =
            self.reader.samples::<i16>().take(len * channels).collect::<Result<_, _>>()?;
        Ok((!interleaved.is_empty()).then(|| {
            interleaved.iter().step_by(channels).map(|&s| f32::from(s) / 32768.0).collect()
        }))
    }
}

pub fn mono(path: &Path) -> Result<(Vec<f32>, f32), Box<dyn Error>> {
    let track = Track::open(path)?;
    let sample_rate = track.sample_rate();
    Ok((track.samples()?, sample_rate))
}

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
    fn mono_is_the_samples_and_the_sample_rate() {
        let file = stereo_track();
        assert_eq!(mono(file.path()).unwrap(), (vec![0.5, 0.0, -0.25, 0.125], 9600.0));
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
            Track::open(file.path()).err().map(|error| error.to_string()),
            Some("expected 16-bit PCM WAV with at least one channel".to_owned())
        );
    }
}
