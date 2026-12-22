//! Turns what the microphone gives (any rate, any channel count) into 16 kHz mono for whisper.

/// The rate whisper expects.
pub const WHISPER_HZ: u32 = 16_000;

/// Averages interleaved frames of `channels` samples into one channel.
pub fn to_mono(samples: &[f32], channels: u16) -> Vec<f32> {
    let n = usize::from(channels.max(1));
    if n == 1 {
        return samples.to_vec();
    }
    samples
        .chunks_exact(n)
        .map(|f| f.iter().sum::<f32>() / n as f32)
        .collect()
}

/// Resamples one channel from `from_hz` to `to_hz`. Going down averages the source samples each
/// output sample covers, a cheap low-pass against aliasing; going up interpolates linearly.
pub fn resample(samples: &[f32], from_hz: u32, to_hz: u32) -> Vec<f32> {
    if from_hz == to_hz || samples.is_empty() || from_hz == 0 || to_hz == 0 {
        return samples.to_vec();
    }
    let step = f64::from(from_hz) / f64::from(to_hz);
    let out_len = (samples.len() as f64 / step).floor() as usize;
    let last = samples.len() - 1;
    (0..out_len)
        .map(|i| {
            let pos = i as f64 * step;
            if step > 1.0 {
                let start = pos.floor() as usize;
                let end = (((i + 1) as f64 * step).floor() as usize).clamp(start + 1, last + 1);
                let span = &samples[start..end];
                span.iter().sum::<f32>() / span.len() as f32
            } else {
                let at = pos.floor() as usize;
                let frac = (pos - at as f64) as f32;
                let next = samples[(at + 1).min(last)];
                samples[at] + (next - samples[at]) * frac
            }
        })
        .collect()
}

/// Interleaved capture at `rate` with `channels` channels, as 16 kHz mono.
pub fn for_whisper(samples: &[f32], channels: u16, rate: u32) -> Vec<f32> {
    resample(&to_mono(samples, channels), rate, WHISPER_HZ)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_frames_average_to_one_channel() {
        assert_eq!(
            to_mono(&[1.0, 0.0, 0.5, 0.5, -1.0, 1.0], 2),
            [0.5, 0.5, 0.0]
        );
        assert_eq!(to_mono(&[0.25, 0.75], 1), [0.25, 0.75]);
    }

    #[test]
    fn a_partial_last_frame_is_dropped() {
        assert_eq!(to_mono(&[1.0, 1.0, 1.0], 2), [1.0]);
    }

    #[test]
    fn forty_eight_khz_becomes_a_third_as_long() {
        let one_second = vec![0.5; 48_000];
        let out = resample(&one_second, 48_000, WHISPER_HZ);
        assert_eq!(out.len(), 16_000);
        assert!(out.iter().all(|s| (s - 0.5).abs() < 1e-6));
    }

    #[test]
    fn going_down_averages_each_span() {
        assert_eq!(
            resample(&[0.0, 0.25, 0.5, 1.0, 1.0, 1.0], 48, 16),
            [0.25, 1.0]
        );
    }

    #[test]
    fn odd_rates_keep_the_length_ratio() {
        let out = resample(&vec![0.0; 44_100], 44_100, WHISPER_HZ);
        assert_eq!(out.len(), 16_000);
    }

    #[test]
    fn going_up_interpolates() {
        assert_eq!(resample(&[0.0, 1.0], 8_000, 16_000), [0.0, 0.5, 1.0, 1.0]);
    }

    #[test]
    fn same_rate_and_empty_input_pass_through() {
        assert_eq!(resample(&[0.1, 0.2], 16_000, 16_000), [0.1, 0.2]);
        assert!(resample(&[], 48_000, 16_000).is_empty());
    }

    #[test]
    fn stereo_forty_eight_khz_is_ready_for_whisper() {
        let frames: Vec<f32> = (0..48_000).flat_map(|_| [1.0, 0.0]).collect();
        let out = for_whisper(&frames, 2, 48_000);
        assert_eq!(out.len(), 16_000);
        assert!(out.iter().all(|s| (s - 0.5).abs() < 1e-6));
    }
}
