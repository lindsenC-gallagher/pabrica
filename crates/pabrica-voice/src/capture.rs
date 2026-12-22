//! Records the default microphone with cpal while push-to-talk is held.
//!
//! The cpal stream lives on its own thread, since it is not `Send` on every platform.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::VoiceError;
use crate::resample::for_whisper;

/// A recording stops by itself after this long, so the microphone is never left open.
pub const MAX_LENGTH: Duration = Duration::from_secs(60);

/// What the microphone gave, before resampling.
struct Captured {
    samples: Vec<f32>,
    channels: u16,
    rate: u32,
}

/// A recording in progress. Dropping it stops the microphone and throws the audio away.
pub struct Recording {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<Result<Captured, VoiceError>>>,
    level: Arc<AtomicU32>,
}

impl Recording {
    /// Opens the default input device and starts recording.
    pub fn start() -> Result<Recording, VoiceError> {
        let (stop, stopped) = mpsc::channel::<()>();
        let (ready, started) = mpsc::channel::<Result<(), VoiceError>>();
        let level = Arc::new(AtomicU32::new(0));
        let meter = level.clone();
        let thread = std::thread::Builder::new()
            .name("pabrica-mic".into())
            .spawn(move || record(stopped, ready, meter))?;
        match started.recv() {
            Ok(Ok(())) => Ok(Recording {
                stop: Some(stop),
                thread: Some(thread),
                level,
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(VoiceError::Mic("the recording thread stopped".into())),
        }
    }

    /// The loudest sample of the latest buffer, 0 to 1, for a level meter.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// Stops recording and returns the audio as 16 kHz mono.
    pub fn finish(mut self) -> Result<Vec<f32>, VoiceError> {
        drop(self.stop.take());
        let thread = self
            .thread
            .take()
            .ok_or_else(|| VoiceError::Mic("already finished".into()))?;
        let c = thread
            .join()
            .map_err(|_| VoiceError::Mic("the recording thread panicked".into()))??;
        Ok(for_whisper(&c.samples, c.channels, c.rate))
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        drop(self.stop.take());
    }
}

fn record(
    stopped: mpsc::Receiver<()>,
    ready: mpsc::Sender<Result<(), VoiceError>>,
    level: Arc<AtomicU32>,
) -> Result<Captured, VoiceError> {
    let buf = Arc::new(Mutex::new(Vec::<f32>::new()));
    let opened = open(buf.clone(), level);
    let (stream, channels, rate) = match opened {
        Ok(s) => s,
        Err(e) => {
            let _ = ready.send(Err(VoiceError::Mic(e.to_string())));
            return Err(e);
        }
    };
    let _ = ready.send(Ok(()));
    // Waits for `finish` or a drop (the sender goes away), or the time limit.
    let _ = stopped.recv_timeout(MAX_LENGTH);
    drop(stream);
    let samples = std::mem::take(&mut *buf.lock().map_err(|_| poisoned())?);
    Ok(Captured {
        samples,
        channels,
        rate,
    })
}

fn open(
    buf: Arc<Mutex<Vec<f32>>>,
    level: Arc<AtomicU32>,
) -> Result<(cpal::Stream, u16, u32), VoiceError> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| VoiceError::Mic("no microphone found".into()))?;
    let supported = device
        .default_input_config()
        .map_err(|e| VoiceError::Mic(e.to_string()))?;
    let config = supported.config();
    let (channels, rate) = (config.channels, config.sample_rate);
    let limit = MAX_LENGTH.as_secs() as usize * rate as usize * usize::from(channels);
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, &config, buf, level, limit),
        SampleFormat::I16 => build::<i16>(&device, &config, buf, level, limit),
        SampleFormat::U16 => build::<u16>(&device, &config, buf, level, limit),
        SampleFormat::I32 => build::<i32>(&device, &config, buf, level, limit),
        SampleFormat::I8 => build::<i8>(&device, &config, buf, level, limit),
        SampleFormat::U8 => build::<u8>(&device, &config, buf, level, limit),
        other => Err(VoiceError::Mic(format!(
            "unsupported sample format {other}"
        ))),
    }?;
    stream.play().map_err(|e| VoiceError::Mic(e.to_string()))?;
    Ok((stream, channels, rate))
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    buf: Arc<Mutex<Vec<f32>>>,
    level: Arc<AtomicU32>,
    limit: usize,
) -> Result<cpal::Stream, VoiceError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device
        .build_input_stream::<T, _, _>(
            *config,
            move |data: &[T], _| {
                let mut peak = 0f32;
                if let Ok(mut b) = buf.lock() {
                    let room = limit.saturating_sub(b.len());
                    for s in data.iter().take(room) {
                        let v = <f32 as FromSample<T>>::from_sample_(*s);
                        peak = peak.max(v.abs());
                        b.push(v);
                    }
                }
                level.store(peak.min(1.0).to_bits(), Ordering::Relaxed);
            },
            |e| eprintln!("pabrica: microphone: {e}"),
            None,
        )
        .map_err(|e| VoiceError::Mic(e.to_string()))
}

fn poisoned() -> VoiceError {
    VoiceError::Mic("the audio buffer was poisoned".into())
}
