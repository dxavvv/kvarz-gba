//! Wyjście audio: kolejka próbek z emulatora (32768 Hz, stereo) → urządzenie (cpal).
//!
//! Callback urządzenia sam resampluje liniowo do jego częstotliwości. Rozmiar
//! kolejki służy też do synchronizacji emulacji z zegarem audio.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream};

const SOURCE_RATE: f64 = gba_core::apu::SAMPLE_RATE as f64;

type Queue = Arc<Mutex<VecDeque<f32>>>;

/// Docelowa długość kolejki: ok. 50 ms audio (w ramkach emulatora).
pub const TARGET_QUEUE_FRAMES: usize = gba_core::apu::SAMPLE_RATE as usize / 20;
/// Wzmocnienie części proporcjonalnej i całkującej regulatora oraz maksymalna korekta (±30%).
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
    /// `None`, jeśli brak urządzenia lub nie da się uruchomić strumienia.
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

    /// Dokłada próbki stereo (przeplot L/R) w częstotliwości emulatora.
    pub fn push(&self, samples: &[f32]) {
        if let Ok(mut q) = self.queue.lock() {
            q.extend(samples.iter().copied());
        }
    }

    /// Ile ramek stereo (w częstotliwości emulatora) czeka w kolejce.
    pub fn queued_frames(&self) -> usize {
        self.queue.lock().map(|q| q.len() / 2).unwrap_or(0)
    }

    /// Ile ramek urządzenia zostało dotąd wyemitowanych (do diagnostyki tempa).
    pub fn device_frames(&self) -> u64 {
        self.consumed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Odrzuca najstarsze próbki, gdy kolejka przekracza `max_frames` (zabezpieczenie przed
    /// narastającym opóźnieniem dźwięku, np. po zawieszeniu okna).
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
    // Regulacja częstotliwości próbkowania (PI): urządzenia audio często grają odrobinę szybciej lub
    // wolniej, niż deklarują. Gdy kolejka puchnie, zużywamy ją nieco szybciej, gdy się kurczy – wolniej.
    // Dzięki temu tempo gry wyznacza zegar emulatora, a dźwięk i tak nie trzeszczy i trzyma wysokość.
    let target = TARGET_QUEUE_FRAMES as f64;
    let mut adjust = 0.0f64;
    // Stan resamplera: dwie sąsiednie próbki źródłowe i ułamkowa pozycja między nimi.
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
                        // Przy niedoborze próbek trzymamy ostatnią wartość (cisza zamiast trzasku).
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
