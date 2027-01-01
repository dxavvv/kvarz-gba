//! Audio output: a queue of samples from the emulator (32768 Hz, stereo) → the device (cpal).
//!
//! The device callback itself resamples linearly to the device rate. The size of the
//! queue also serves to synchronise the emulation with the audio clock.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream};

const SOURCE_RATE: f64 = gba_core::apu::SAMPLE_RATE as f64;

type Queue = Arc<Mutex<VecDeque<f32>>>;

/// Target queue length: about 50 ms of audio (in emulator frames).
pub const TARGET_QUEUE_FRAMES: usize = gba_core::apu::SAMPLE_RATE as usize / 20;
/// Gain of the proportional and integral parts of the controller and the maximum correction (±30%).
const RATE_KP: f64 = 0.01;
const RATE_KI: f64 = 0.002;
const RATE_LIMIT: f64 = 0.3;

pub struct AudioOut {
    queue: Queue,
    consumed: Arc<std::sync::atomic::AtomicU64>,
    pub device_rate: u32,
    _stream: Stream,
}

impl AudioOut {
    /// `None` if there is no device or the stream cannot be started.
    pub fn new() -> Option<Self> {
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let config = device.default_output_config().ok()?;
        let queue: Queue = Arc::new(Mutex::new(VecDeque::new()));
        let consumed = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let device_rate = config.sample_rate();

        let stream = match config.sample_format() {
            SampleFormat::F32 => {
                build::<f32>(&device, config.into(), queue.clone(), consumed.clone())
            }
            SampleFormat::I16 => {
                build::<i16>(&device, config.into(), queue.clone(), consumed.clone())
            }
            SampleFormat::U16 => {
                build::<u16>(&device, config.into(), queue.clone(), consumed.clone())
            }
            SampleFormat::I32 => {
                build::<i32>(&device, config.into(), queue.clone(), consumed.clone())
            }
            _ => None,
        }?;
        stream.play().ok()?;
        Some(Self {
            queue,
            consumed,
            device_rate,
            _stream: stream,
        })
    }

    /// Adds stereo samples (interleaved L/R) at the emulator's rate.
    pub fn push(&self, samples: &[f32]) {
        if let Ok(mut q) = self.queue.lock() {
            q.extend(samples.iter().copied());
        }
    }

    /// How many stereo frames (at the emulator's rate) wait in the queue.
    pub fn queued_frames(&self) -> usize {
        self.queue.lock().map(|q| q.len() / 2).unwrap_or(0)
    }

    /// How many device frames have been played so far (to diagnose the pace).
    pub fn device_frames(&self) -> u64 {
        self.consumed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Discards the oldest samples when the queue exceeds `max_frames` (protection against a
    /// growing sound delay, e.g. after the window froze).
    pub fn trim(&self, max_frames: usize) {
        if let Ok(mut q) = self.queue.lock() {
            let frames = q.len() / 2;
            if frames > max_frames {
                q.drain(..(frames - max_frames) * 2);
            }
        }
    }

    pub fn clear(&self) {
        if let Ok(mut q) = self.queue.lock() {
            q.clear();
        }
    }
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    queue: Queue,
    consumed: Arc<std::sync::atomic::AtomicU64>,
) -> Option<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let step = SOURCE_RATE / config.sample_rate as f64;
    // Sample rate control (PI): audio devices often play slightly faster or
    // slower than they declare. When the queue swells we consume it a little faster, when it shrinks, slower.
    // The pace of the game is thus set by the emulator's clock, and the sound still does not crackle and keeps its pitch.
    let target = TARGET_QUEUE_FRAMES as f64;
    let mut adjust = 0.0f64;
    // Resampler state: two neighbouring source samples and the fractional position between them.
    let (mut prev, mut next) = ([0.0f32; 2], [0.0f32; 2]);
    let mut pos = 0.0f64;

    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                let Ok(mut q) = queue.lock() else { return };
                consumed.fetch_add(
                    (data.len() / channels) as u64,
                    std::sync::atomic::Ordering::Relaxed,
                );
                let error = (((q.len() / 2) as f64 - target) / target).clamp(-1.0, 1.0);
                adjust = (adjust + RATE_KI * error).clamp(-RATE_LIMIT, RATE_LIMIT);
                let step = step * (1.0 + adjust + RATE_KP * error);
                for frame in data.chunks_mut(channels) {
                    pos += step;
                    while pos >= 1.0 {
                        pos -= 1.0;
                        prev = next;
                        // When samples run short we hold the last value (silence instead of a pop).
                        if q.len() >= 2 {
                            next = [q.pop_front().unwrap_or(0.0), q.pop_front().unwrap_or(0.0)];
                        }
                    }
                    let t = pos as f32;
                    let l = prev[0] + (next[0] - prev[0]) * t;
                    let r = prev[1] + (next[1] - prev[1]) * t;
                    for (i, out) in frame.iter_mut().enumerate() {
                        let v = match (channels, i) {
                            (1, _) => (l + r) * 0.5,
                            (_, 0) => l,
                            (_, 1) => r,
                            _ => 0.0,
                        };
                        *out = T::from_sample(v.clamp(-1.0, 1.0));
                    }
                }
            },
            |err| eprintln!("audio stream error: {err}"),
            None,
        )
        .ok()
}
