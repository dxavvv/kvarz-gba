//! Capturing sound from the microphone (default input device) for recordings.
//!
//! The stream is opened only after the microphone button is clicked: until the user turns it
//! on, the program captures nothing. The device callback mixes the channels to mono and puts
//! the samples in a queue; the emulation thread collects them every frame, converts the sample rate to
//! that of the file and passes them to the recorder, which mixes them with the game sound.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream};

use crate::i18n::{t, tf};

/// The most buffered samples (about 1 s), a safeguard in case nobody collects them.
const MAX_BUFFERED_SECONDS: usize = 1;

struct Shared {
    samples: Mutex<Vec<f32>>,
    /// Peak volume of the last samples ×1000 (for the level indicator).
    peak_milli: AtomicU32,
}

pub struct Mic {
    shared: Arc<Shared>,
    pub device_name: String,
    rate: u32,
    resampler: crate::record::MonoResampler,
    _stream: Stream,
}

impl Mic {
    /// Opens the default microphone. The error has a readable description for the user.
    pub fn open(target_rate: u32) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| t("no microphone found (check your system sound settings)"))?;
        let device_name = device
            .description()
            .map(|d| d.name().to_owned())
            .unwrap_or_else(|_| "microphone".to_owned());
        let config = device
            .default_input_config()
            .map_err(|e| tf("microphone unavailable: {0}", &[&e]))?;
        let rate = config.sample_rate();
        let channels = config.channels() as usize;
        let shared = Arc::new(Shared {
            samples: Mutex::new(Vec::new()),
            peak_milli: AtomicU32::new(0),
        });
        let cap = rate as usize * MAX_BUFFERED_SECONDS;
        let stream = match config.sample_format() {
            SampleFormat::F32 => {
                build::<f32>(&device, config.into(), channels, cap, shared.clone())
            }
            SampleFormat::I16 => {
                build::<i16>(&device, config.into(), channels, cap, shared.clone())
            }
            SampleFormat::U16 => {
                build::<u16>(&device, config.into(), channels, cap, shared.clone())
            }
            SampleFormat::I32 => {
                build::<i32>(&device, config.into(), channels, cap, shared.clone())
            }
            other => Err(tf(
                "unsupported microphone sample format: {0}",
                &[&format!("{other:?}")],
            )),
        }?;
        stream.play().map_err(|e| {
            tf(
                "can't start the microphone (is access blocked in the privacy settings?): {0}",
                &[&e],
            )
        })?;
        Ok(Self {
            shared,
            device_name,
            rate,
            resampler: crate::record::MonoResampler::new(rate, target_rate),
            _stream: stream,
        })
    }

    /// Collects the gathered samples, converts their rate to the target one and appends them to `out` (mono).
    pub fn take_into(&mut self, out: &mut Vec<f32>) {
        let raw = match self.shared.samples.lock() {
            Ok(mut s) => std::mem::take(&mut *s),
            Err(_) => return,
        };
        self.resampler.process_into(&raw, out);
    }

    /// Signal level 0..1 (peak since the last read, falls with time).
    pub fn level(&self) -> f32 {
        let v = self.shared.peak_milli.load(Relaxed);
        self.shared.peak_milli.store(v * 7 / 10, Relaxed); // falls by ~30% per read
        (v as f32 / 1000.0).min(1.0)
    }

    pub fn device_rate(&self) -> u32 {
        self.rate
    }
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    cap: usize,
    shared: Arc<Shared>,
) -> Result<Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                let mut peak = 0.0f32;
                let Ok(mut buf) = shared.samples.lock() else {
                    return;
                };
                for frame in data.chunks(channels.max(1)) {
                    let mono = frame.iter().map(|&s| f32::from_sample(s)).sum::<f32>()
                        / frame.len() as f32;
                    peak = peak.max(mono.abs());
                    buf.push(mono);
                }
                if buf.len() > cap {
                    let extra = buf.len() - cap;
                    buf.drain(..extra);
                }
                drop(buf);
                let milli = (peak * 1000.0) as u32;
                if milli > shared.peak_milli.load(Relaxed) {
                    shared.peak_milli.store(milli, Relaxed);
                }
            },
            |err| eprintln!("microphone stream error: {err}"),
            None,
        )
        .map_err(|e| tf("can't open the microphone: {0}", &[&e]))
}
