//! Nagrywanie rozgrywki do pliku AVI (MJPEG + PCM) w osobnym wątku.
//!
//! Wątek emulacji tylko przekazuje gotową klatkę i próbki dźwięku tej klatki; skalowanie,
//! kodowanie JPEG i zapis na dysk robi wątek nagrywania, żeby nie zakłócać tempa gry. Obraz jest
//! powiększany metodą najbliższego sąsiada o całkowity mnożnik, więc piksele pozostają ostre
//! także po wrzuceniu nagrania na serwis, który i tak je przeskaluje.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, SyncSender};
use std::thread::JoinHandle;

use gba_core::ppu::{HEIGHT, WIDTH};
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};

use crate::avi::{AviParams, AviWriter, MAX_FILE_BYTES};
use crate::i18n::t;

/// Częstotliwość próbkowania dźwięku w pliku (rdzeń daje 65 536 Hz, co niektóre odtwarzacze znoszą źle).
pub const AUDIO_RATE: u32 = 48_000;
/// Jakość JPEG (1–100). Przy 4:4:4 i tej wartości pikselart nie ma widocznych artefaktów.
const JPEG_QUALITY: u8 = 92;
/// Ile klatek może czekać na zakodowanie, zanim emulacja zostanie spowolniona.
const QUEUE: usize = 48;

/// Podsumowanie zakończonego nagrania.
#[derive(Clone, Debug)]
pub struct Summary {
    pub path: PathBuf,
    pub frames: u64,
    pub bytes: u64,
    pub seconds: f32,
}

enum Msg {
    /// Piksele klatki, dźwięk gry (stereo `f32`) i świeże próbki mikrofonu (mono, `AUDIO_RATE`).
    Frame(Vec<u32>, Vec<f32>, Vec<f32>),
    Stop,
}

pub struct Recorder {
    tx: Option<SyncSender<Msg>>,
    join: Option<JoinHandle<io::Result<Summary>>>,
    frames: Arc<AtomicU64>,
    bytes: Arc<AtomicU64>,
    /// Ustawiane przez wątek zapisu, gdy plik osiągnął limit rozmiaru albo wystąpił błąd.
    stopped: Arc<AtomicBool>,
}

impl Recorder {
    /// Zaczyna nagranie do `path` z powiększeniem obrazu `scale`× (1–6).
    pub fn start(path: &Path, scale: u32) -> io::Result<Self> {
        let scale = scale.clamp(1, 6) as usize;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = BufWriter::with_capacity(1 << 20, File::create(path)?);
        let params = AviParams {
            width: (WIDTH * scale) as u32,
            height: (HEIGHT * scale) as u32,
            fps_rate: 5_972_750, // 59,7275 Hz
            fps_scale: 100_000,
            audio_rate: AUDIO_RATE,
            channels: 2,
        };
        let avi = AviWriter::new(file, params)?;
        let (tx, rx) = mpsc::sync_channel::<Msg>(QUEUE);
        let frames = Arc::new(AtomicU64::new(0));
        let bytes = Arc::new(AtomicU64::new(0));
        let stopped = Arc::new(AtomicBool::new(false));
        let (f2, b2, s2, p2) = (
            frames.clone(),
            bytes.clone(),
            stopped.clone(),
            path.to_path_buf(),
        );
        let join = std::thread::Builder::new()
            .name("kvarz-rec".into())
            .spawn(move || encode_loop(avi, rx, scale, f2, b2, s2, p2))?;
        Ok(Self {
            tx: Some(tx),
            join: Some(join),
            frames,
            bytes,
            stopped,
        })
    }

    /// Przekazuje klatkę (piksele 0x00RRGGBB) i dźwięk (stereo `f32`) do nagrania.
    /// Zwraca `false`, gdy nagrywanie zakończyło się samo (limit rozmiaru, błąd dysku).
    pub fn push(&self, pixels: &[u32], audio: &[f32], mic: &[f32]) -> bool {
        if self.stopped.load(Relaxed) {
            return false;
        }
        match &self.tx {
            Some(tx) => tx
                .send(Msg::Frame(pixels.to_vec(), audio.to_vec(), mic.to_vec()))
                .is_ok(),
            None => false,
        }
    }

    /// Liczba zapisanych klatek (do licznika czasu w interfejsie).
    pub fn frames(&self) -> u64 {
        self.frames.load(Relaxed)
    }

    pub fn bytes(&self) -> u64 {
        self.bytes.load(Relaxed)
    }

    /// Kończy nagranie i czeka, aż plik zostanie domknięty.
    pub fn finish(mut self) -> io::Result<Summary> {
        self.join_thread()
    }

    fn join_thread(&mut self) -> io::Result<Summary> {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Msg::Stop);
        }
        match self.join.take() {
            Some(j) => j
                .join()
                .unwrap_or_else(|_| Err(io::Error::other(t("the recording thread crashed")))),
            None => Err(io::Error::other(t("the recording has already finished"))),
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.join.is_some() {
            let _ = self.join_thread(); // plik musi zostać domknięty także przy nagłym wyjściu
        }
    }
}

fn encode_loop(
    mut avi: AviWriter<BufWriter<File>>,
    rx: mpsc::Receiver<Msg>,
    scale: usize,
    frames: Arc<AtomicU64>,
    bytes: Arc<AtomicU64>,
    stopped: Arc<AtomicBool>,
    path: PathBuf,
) -> io::Result<Summary> {
    let mut resampler = Resampler::new(gba_core::apu::SAMPLE_RATE, AUDIO_RATE);
    let mut mixer = MicMixer::default();
    let mut pcm_i16: Vec<i16> = Vec::new();
    let mut jpeg = Vec::with_capacity(1 << 17);
    let mut pcm: Vec<u8> = Vec::new();
    let (w, h) = (WIDTH * scale, HEIGHT * scale);
    let mut result = Ok(());
    while let Ok(Msg::Frame(pixels, audio, mic)) = rx.recv() {
        let rgb = scale_rgb(&pixels, WIDTH, HEIGHT, scale);
        jpeg.clear();
        let mut enc = Encoder::new(&mut jpeg, JPEG_QUALITY);
        enc.set_sampling_factor(SamplingFactor::F_1_1);
        if let Err(e) = enc.encode(&rgb, w as u16, h as u16, ColorType::Rgb) {
            result = Err(io::Error::other(e.to_string()));
            break;
        }
        pcm_i16.clear();
        pcm_i16.extend(resampler.process(&audio));
        mixer.feed(&mic);
        mixer.mix(&mut pcm_i16);
        pcm.clear();
        for s in &pcm_i16 {
            pcm.extend_from_slice(&s.to_le_bytes());
        }
        if let Err(e) = avi.write_video(&jpeg).and_then(|()| avi.write_audio(&pcm)) {
            result = Err(e);
            break;
        }
        frames.store(avi.video_frames() as u64, Relaxed);
        bytes.store(avi.bytes_written(), Relaxed);
        if avi.bytes_written() >= MAX_FILE_BYTES {
            break; // limit formatu AVI – domykamy plik i informujemy, że nagranie się skończyło
        }
    }
    stopped.store(true, Relaxed);
    let n = avi.video_frames() as u64;
    let (_, total) = avi.finish()?;
    result?;
    Ok(Summary {
        path,
        frames: n,
        bytes: total,
        seconds: (n as f64 * 100_000.0 / 5_972_750.0) as f32,
    })
}

/// Miksuje mikrofon (mono) z dźwiękiem gry (stereo `i16`).
///
/// Próbki mikrofonu przychodzą porcjami niezależnie od klatek, więc zbieramy małą zaległość
/// (`PRIME`) zanim zaczniemy ją zużywać – dzięki temu drobne wahania czasu nie robią w nagraniu
/// przerw. Gdy zaległość się wyczerpie, czekamy na kolejną; gdy urośnie ponad `MAX`, najstarsze
/// próbki są odrzucane (opóźnienie mikrofonu nie rośnie).
#[derive(Default)]
pub struct MicMixer {
    buf: VecDeque<f32>,
    primed: bool,
}

impl MicMixer {
    /// 20 ms zaległości przed rozpoczęciem miksowania.
    const PRIME: usize = AUDIO_RATE as usize / 50;
    /// 150 ms – górna granica opóźnienia.
    const MAX: usize = AUDIO_RATE as usize * 3 / 20;

    pub fn feed(&mut self, chunk: &[f32]) {
        self.buf.extend(chunk.iter().copied());
        if self.buf.len() > Self::MAX {
            let extra = self.buf.len() - Self::PRIME;
            self.buf.drain(..extra);
        }
    }

    /// Dodaje mikrofon do `pcm` (przeplot L/R); bez zgromadzonych próbek nic nie zmienia.
    pub fn mix(&mut self, pcm: &mut [i16]) {
        if !self.primed {
            if self.buf.len() < Self::PRIME {
                return;
            }
            self.primed = true;
        }
        for frame in pcm.as_chunks_mut::<2>().0 {
            let Some(m) = self.buf.pop_front() else {
                self.primed = false;
                return;
            };
            let m = (m.clamp(-1.0, 1.0) * 32767.0) as i32;
            for s in frame.iter_mut() {
                *s = (*s as i32 + m).clamp(-32767, 32767) as i16;
            }
        }
    }
}

/// Zmiana częstotliwości próbkowania sygnału mono (interpolacja liniowa).
pub struct MonoResampler {
    ratio: f64,
    pos: f64,
    buf: Vec<f32>,
}

impl MonoResampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self {
            ratio: from as f64 / to as f64,
            pos: 0.0,
            buf: Vec::new(),
        }
    }

    /// Przetwarza kolejną porcję i dopisuje wynik do `out`.
    pub fn process_into(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.buf.extend_from_slice(input);
        while self.pos + 1.0 < self.buf.len() as f64 {
            let i = self.pos as usize;
            let f = (self.pos - i as f64) as f32;
            out.push(self.buf[i] + (self.buf[i + 1] - self.buf[i]) * f);
            self.pos += self.ratio;
        }
        let used = (self.pos as usize).min(self.buf.len());
        self.buf.drain(..used);
        self.pos -= used as f64;
    }
}

/// Powiększa obraz `w`×`h` (piksele 0x00RRGGBB) `k` razy metodą najbliższego sąsiada i zwraca RGB.
pub fn scale_rgb(pixels: &[u32], w: usize, h: usize, k: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * k * k * 3);
    let mut row = Vec::with_capacity(w * k * 3);
    for y in 0..h {
        row.clear();
        for &p in &pixels[y * w..(y + 1) * w] {
            let rgb = [(p >> 16) as u8, (p >> 8) as u8, p as u8];
            for _ in 0..k {
                row.extend_from_slice(&rgb);
            }
        }
        for _ in 0..k {
            out.extend_from_slice(&row);
        }
    }
    out
}

/// Zmiana częstotliwości próbkowania z interpolacją liniową (stereo, `f32` → `i16`).
pub struct Resampler {
    /// Ile próbek wejściowych przypada na jedną wyjściową.
    ratio: f64,
    /// Pozycja następnej próbki wyjściowej względem początku `buf`.
    pos: f64,
    buf: Vec<[f32; 2]>,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self {
            ratio: from as f64 / to as f64,
            pos: 0.0,
            buf: Vec::new(),
        }
    }

    /// Przetwarza kolejną porcję przeplecionych próbek stereo; zwraca przeplecione `i16`.
    pub fn process(&mut self, input: &[f32]) -> Vec<i16> {
        self.buf.extend(input.as_chunks::<2>().0.iter().copied());
        let mut out = Vec::with_capacity((input.len() as f64 / self.ratio) as usize + 4);
        let to_i16 = |x: f32| (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        while self.pos + 1.0 < self.buf.len() as f64 {
            let i = self.pos as usize;
            let f = (self.pos - i as f64) as f32;
            let (a, b) = (self.buf[i], self.buf[i + 1]);
            out.push(to_i16(a[0] + (b[0] - a[0]) * f));
            out.push(to_i16(a[1] + (b[1] - a[1]) * f));
            self.pos += self.ratio;
        }
        let used = (self.pos as usize).min(self.buf.len());
        self.buf.drain(..used);
        self.pos -= used as f64;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling_repeats_pixels_in_both_axes() {
        // 2×1: czerwony, niebieski → ×2 daje 4×2 (dwa wiersze po cztery piksele).
        let rgb = scale_rgb(&[0xFF0000, 0x0000FF], 2, 1, 2);
        assert_eq!(rgb.len(), 4 * 2 * 3);
        let row = [255, 0, 0, 255, 0, 0, 0, 0, 255, 0, 0, 255];
        assert_eq!(&rgb[..12], &row);
        assert_eq!(&rgb[12..], &row);
    }

    #[test]
    fn resampler_keeps_dc_level_and_expected_length() {
        let mut r = Resampler::new(65_536, 48_000);
        let input = vec![0.5f32; 2 * 65_536]; // 1 s stereo
        let out = r.process(&input);
        let frames = out.len() / 2;
        assert!(
            (47_990..=48_001).contains(&frames),
            "po 1 s powinno być ok. 48000 ramek, jest {frames}"
        );
        assert!(
            out.iter().all(|&s| (s - 16384).abs() <= 1),
            "stały sygnał musi pozostać stały"
        );
    }

    #[test]
    fn resampler_is_continuous_across_chunks() {
        // Podział wejścia na porcje nie może zmieniać wyniku ani gubić próbek.
        let input: Vec<f32> = (0..2 * 3000)
            .map(|i| ((i / 2) as f32 * 0.01).sin())
            .collect();
        let whole = Resampler::new(65_536, 48_000).process(&input);
        let mut split = Resampler::new(65_536, 48_000);
        let mut parts = Vec::new();
        for c in input.chunks(2 * 257) {
            parts.extend(split.process(c));
        }
        assert_eq!(whole, parts);
    }

    #[test]
    fn mic_is_mixed_in_after_priming_and_never_overflows() {
        let mut m = MicMixer::default();
        let mut game = vec![1000i16; 2 * 800];
        // Za mało próbek mikrofonu (< 20 ms): dźwięk gry bez zmian.
        m.feed(&[0.5; 100]);
        m.mix(&mut game);
        assert!(game.iter().all(|&s| s == 1000));
        // Po zebraniu zaległości mikrofon jest dodawany do obu kanałów.
        m.feed(&[0.5; 1000]);
        m.mix(&mut game);
        let add = (0.5f32 * 32767.0) as i16;
        assert_eq!(&game[..2], &[1000 + add, 1000 + add]);
        // Głośny mikrofon + głośna gra: przycinanie zamiast zawinięcia.
        let mut loud = MicMixer::default();
        loud.feed(&[1.0; 2000]);
        let mut pcm = vec![30000i16; 8];
        loud.mix(&mut pcm);
        assert!(pcm.iter().all(|&s| s == 32767));
    }

    #[test]
    fn mic_mixer_rebuffers_after_running_dry_and_bounds_latency() {
        let mut m = MicMixer::default();
        m.feed(&[0.2; MicMixer::PRIME]);
        let mut pcm = vec![0i16; 2 * (MicMixer::PRIME + 50)];
        m.mix(&mut pcm); // zużywa wszystko i zostawia ciszę na końcu
        assert!(pcm[..2 * MicMixer::PRIME].iter().all(|&s| s != 0));
        assert!(
            pcm[2 * MicMixer::PRIME..].iter().all(|&s| s == 0),
            "brak próbek = cisza, nie powtarzanie"
        );
        // Po wyczerpaniu czekamy na nową zaległość (nie miksujemy po kilka próbek).
        m.feed(&[0.2; 10]);
        let mut again = vec![0i16; 4];
        m.mix(&mut again);
        assert_eq!(again, [0, 0, 0, 0]);
        // Nadmiar jest odrzucany: opóźnienie mikrofonu nie rośnie bez końca.
        let mut slow = MicMixer::default();
        slow.feed(&vec![0.1; MicMixer::MAX * 3]);
        assert!(slow.buf.len() <= MicMixer::MAX);
    }

    #[test]
    fn mono_resampler_yields_expected_length_and_level() {
        let mut r = MonoResampler::new(44_100, 48_000);
        let mut out = Vec::new();
        r.process_into(&vec![0.25; 44_100], &mut out);
        assert!((47_990..=48_001).contains(&out.len()), "{}", out.len());
        assert!(out.iter().all(|&s| (s - 0.25).abs() < 1e-6));
    }

    #[test]
    fn resampler_clips_instead_of_wrapping() {
        let out = Resampler::new(48_000, 48_000).process(&[2.0, -2.0, 2.0, -2.0, 2.0, -2.0]);
        assert_eq!(&out[..2], &[32767, -32767]);
    }

    #[test]
    fn recording_produces_a_playable_container() {
        let path = std::env::temp_dir().join(format!("kvarz-test-{}.avi", std::process::id()));
        let rec = Recorder::start(&path, 2).expect("start");
        let frame: Vec<u32> = (0..WIDTH * HEIGHT)
            .map(|i| {
                if (i / WIDTH + i % WIDTH).is_multiple_of(2) {
                    0x00FF8000
                } else {
                    0x00102030
                }
            })
            .collect();
        let audio = vec![0.25f32; 2 * 1097];
        for _ in 0..6 {
            assert!(rec.push(&frame, &audio, &[0.1; 800]));
        }
        let s = rec.finish().expect("finish");
        assert_eq!(s.frames, 6);
        let bytes = std::fs::read(&path).expect("odczyt");
        let _ = std::fs::remove_file(&path);
        assert_eq!(bytes.len() as u64, s.bytes);
        assert_eq!(&bytes[..4], b"RIFF");
        assert!(bytes.windows(4).any(|w| w == b"MJPG"));
        // Każda klatka to poprawny JPEG (zaczyna się od SOI FF D8, kończy EOI FF D9).
        let first = bytes
            .windows(4)
            .position(|w| w == b"00dc")
            .expect("fragment wideo")
            + 8;
        assert_eq!(&bytes[first..first + 2], &[0xFF, 0xD8]);
    }
}
