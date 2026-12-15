//! Audio helpers for the benchmark: WAV input and output, resampling to
//! 16 kHz mono, and the energy-based speech bounds used to time latencies.
//!
//! Nothing here writes to disk unless the caller passes a path to
//! [`write_wav_16k`].

use std::path::Path;
use thiserror::Error;

/// Sample rate every model in the benchmark takes.
pub const SAMPLE_RATE: u32 = 16_000;

/// Reading or writing audio failed.
#[derive(Debug, Error)]
pub enum AudioError {
    /// The WAV file could not be read or written.
    #[error("wav: {0}")]
    Wav(#[from] hound::Error),
    /// The file is not in a format the benchmark accepts.
    #[error("unsupported audio: {0}")]
    Unsupported(String),
}

/// Reads a WAV file as 16 kHz mono f32 samples in [-1, 1]. Integer PCM of
/// 8 to 32 bits and 32-bit float are accepted; several channels are averaged
/// to mono and any other sample rate is resampled with [`resample`].
pub fn read_wav_16k(path: &Path) -> Result<Vec<f32>, AudioError> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    let channels = usize::from(spec.channels.max(1));
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            if spec.bits_per_sample == 0 || spec.bits_per_sample > 32 {
                return Err(AudioError::Unsupported(format!(
                    "{} bits per sample",
                    spec.bits_per_sample
                )));
            }
            let scale = (1u64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 / scale))
                .collect::<Result<_, _>>()?
        }
    };
    let mono = to_mono(&interleaved, channels);
    Ok(resample(&mono, spec.sample_rate, SAMPLE_RATE))
}

/// Writes 16 kHz mono samples as a 16-bit PCM WAV file. Samples are clamped
/// to [-1, 1].
pub fn write_wav_16k(path: &Path, samples: &[f32]) -> Result<(), AudioError> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec)?;
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        w.write_sample(v)?;
    }
    w.finalize()?;
    Ok(())
}

/// Averages interleaved channels into one.
pub fn to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks(channels)
        .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
        .collect()
}

/// Resamples mono audio from `from` Hz to `to` Hz.
///
/// When downsampling, a 127-tap Hann-windowed sinc low-pass at 0.45 x the
/// target rate removes content that would alias; then each output sample is
/// linearly interpolated from the filtered signal. Good enough for speech
/// recognition input, not for music.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() || from == 0 || to == 0 {
        return input.to_vec();
    }
    let filtered = if to < from {
        lowpass(input, 0.45 * to as f64 / from as f64)
    } else {
        input.to_vec()
    };
    let ratio = from as f64 / to as f64;
    let out_len = ((input.len() as f64) / ratio).floor() as usize;
    (0..out_len)
        .map(|i| {
            let pos = i as f64 * ratio;
            let i0 = pos.floor() as usize;
            let frac = (pos - i0 as f64) as f32;
            let a = filtered[i0.min(filtered.len() - 1)];
            let b = filtered[(i0 + 1).min(filtered.len() - 1)];
            a + (b - a) * frac
        })
        .collect()
}

/// Windowed-sinc low-pass. `cutoff` is a fraction of the input sample rate.
fn lowpass(input: &[f32], cutoff: f64) -> Vec<f32> {
    const TAPS: usize = 127;
    let mid = (TAPS / 2) as f64;
    let mut kernel: Vec<f64> = (0..TAPS)
        .map(|n| {
            let x = n as f64 - mid;
            let sinc = if x == 0.0 {
                2.0 * cutoff
            } else {
                (2.0 * std::f64::consts::PI * cutoff * x).sin() / (std::f64::consts::PI * x)
            };
            let hann =
                0.5 - 0.5 * (2.0 * std::f64::consts::PI * n as f64 / (TAPS - 1) as f64).cos();
            sinc * hann
        })
        .collect();
    let sum: f64 = kernel.iter().sum();
    for k in &mut kernel {
        *k /= sum;
    }
    let half = TAPS / 2;
    (0..input.len())
        .map(|i| {
            let mut acc = 0.0f64;
            for (k, &h) in kernel.iter().enumerate() {
                let j = i as isize + k as isize - half as isize;
                if j >= 0 && (j as usize) < input.len() {
                    acc += h * f64::from(input[j as usize]);
                }
            }
            acc as f32
        })
        .collect()
}

/// Settings of the energy detector that finds where speech starts and ends.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SpeechDetector {
    /// Analysis frame length in milliseconds (frames do not overlap).
    pub frame_ms: u32,
    /// A frame is speech when its RMS level is at least this many dB above
    /// the noise floor.
    pub above_floor_db: f64,
    /// ... and at least this absolute level in dBFS.
    pub min_level_dbfs: f64,
    /// Speech starts at the first run of this many consecutive speech frames.
    pub min_run_frames: usize,
}

impl Default for SpeechDetector {
    /// 20 ms frames; speech is at least 12 dB above the floor and at least
    /// -50 dBFS; speech starts at the first run of 3 speech frames (60 ms).
    fn default() -> Self {
        SpeechDetector {
            frame_ms: 20,
            above_floor_db: 12.0,
            min_level_dbfs: -50.0,
            min_run_frames: 3,
        }
    }
}

/// Where speech is in a recording, in seconds from its first sample.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SpeechBounds {
    /// Start of the first frame of the first qualifying run of speech frames.
    pub start_s: f64,
    /// End of the last speech frame.
    pub end_s: f64,
}

impl SpeechDetector {
    /// Finds the speech bounds of 16 kHz mono audio, or `None` if no run of
    /// speech frames is found.
    ///
    /// The noise floor is the 10th percentile of frame levels in dBFS. A frame
    /// is speech when its level is at least `max(floor + above_floor_db,
    /// min_level_dbfs)`. Start of speech is the first frame of the first run
    /// of `min_run_frames` speech frames; end of speech is the end of the last
    /// speech frame in the recording.
    pub fn bounds(&self, samples: &[f32]) -> Option<SpeechBounds> {
        let frame = (SAMPLE_RATE * self.frame_ms / 1000) as usize;
        if frame == 0 || samples.len() < frame {
            return None;
        }
        let levels: Vec<f64> = samples
            .chunks_exact(frame)
            .map(|f| {
                let ms =
                    f.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>() / f.len() as f64;
                10.0 * ms.max(1e-12).log10()
            })
            .collect();
        let floor = crate::score::percentile(&levels, 10.0)?;
        let threshold = (floor + self.above_floor_db).max(self.min_level_dbfs);
        let is_speech: Vec<bool> = levels.iter().map(|&l| l >= threshold).collect();
        let run = self.min_run_frames.max(1);
        let first = (0..is_speech.len().saturating_sub(run - 1))
            .find(|&i| is_speech[i..i + run].iter().all(|&s| s))?;
        let last = is_speech.iter().rposition(|&s| s)?;
        let secs = |frames: usize| (frames * frame) as f64 / f64::from(SAMPLE_RATE);
        Some(SpeechBounds {
            start_s: secs(first),
            end_s: secs(last + 1),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, secs: f64, rate: u32, amp: f32) -> Vec<f32> {
        let n = (secs * f64::from(rate)) as usize;
        (0..n)
            .map(|i| {
                amp * (2.0 * std::f64::consts::PI * freq * i as f64 / f64::from(rate)).sin() as f32
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn resample_length_and_passband() {
        let x = tone(440.0, 1.0, 48_000, 0.5);
        let y = resample(&x, 48_000, 16_000);
        assert_eq!(y.len(), 16_000);
        // A 440 Hz tone keeps its level (RMS of a 0.5 sine is ~0.354).
        let r = rms(&y[1000..15000]);
        assert!((r - 0.3536).abs() < 0.02, "rms {r}");
    }

    #[test]
    fn resample_removes_aliasing_content() {
        // 12 kHz cannot be represented at 16 kHz and must be filtered out.
        let x = tone(12_000.0, 1.0, 48_000, 0.5);
        let y = resample(&x, 48_000, 16_000);
        assert!(rms(&y[1000..15000]) < 0.02);
    }

    #[test]
    fn resample_identity_and_upsample() {
        let x = vec![0.1, 0.2, 0.3];
        assert_eq!(resample(&x, 16_000, 16_000), x);
        assert_eq!(
            resample(&tone(100.0, 0.5, 8_000, 0.1), 8_000, 16_000).len(),
            8_000
        );
    }

    #[test]
    fn mono_averages_channels() {
        assert_eq!(to_mono(&[1.0, 0.0, 0.5, 0.5], 2), vec![0.5, 0.5]);
        assert_eq!(to_mono(&[0.3], 1), vec![0.3]);
    }

    #[test]
    fn speech_bounds_find_tone_burst() {
        // 0.5 s near-silence, 1 s tone, 0.5 s near-silence.
        let mut x = vec![0.0005f32; 8_000];
        x.extend(tone(300.0, 1.0, 16_000, 0.3));
        x.extend(vec![0.0005f32; 8_000]);
        let b = SpeechDetector::default().bounds(&x).unwrap();
        assert!((b.start_s - 0.5).abs() < 0.021, "{b:?}");
        assert!((b.end_s - 1.5).abs() < 0.021, "{b:?}");
    }

    #[test]
    fn speech_bounds_ignore_click_and_silence() {
        let mut x = vec![0.0f32; 16_000];
        // A 20 ms click is shorter than the 60 ms run and is not a start.
        for v in &mut x[3_200..3_520] {
            *v = 0.5;
        }
        x.extend(tone(300.0, 0.5, 16_000, 0.3));
        let b = SpeechDetector::default().bounds(&x).unwrap();
        assert!((b.start_s - 1.0).abs() < 0.021, "{b:?}");
        assert!(SpeechDetector::default().bounds(&[0.0; 16_000]).is_none());
        assert!(SpeechDetector::default().bounds(&[]).is_none());
    }

    #[test]
    fn wav_roundtrip() {
        let dir = std::env::temp_dir().join(format!("reflex-voice-wav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.wav");
        let x = tone(300.0, 0.25, 16_000, 0.3);
        write_wav_16k(&p, &x).unwrap();
        let y = read_wav_16k(&p).unwrap();
        assert_eq!(y.len(), x.len());
        assert!(x.iter().zip(&y).all(|(a, b)| (a - b).abs() < 1e-3));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
