//! Minimalny zapis kontenera AVI (RIFF): jeden strumień wideo MJPEG i jeden dźwięk PCM 16-bit.
//!
//! Format wybrano, bo jest prosty i nie wymaga zewnętrznego kodera (np. ffmpeg), a odtwarza go
//! każdy popularny odtwarzacz (VLC, mpv, Windows, przeglądarki po konwersji). Układ pliku:
//!
//! ```text
//! RIFF 'AVI '
//!   LIST 'hdrl'  ← avih + dwa LIST 'strl' (wideo: strh+strf, dźwięk: strh+strf)
//!   LIST 'movi'  ← kolejne fragmenty '00dc' (klatka JPEG) i '01wb' (próbki PCM)
//!   idx1         ← indeks wszystkich fragmentów (offset liczony od znacznika 'movi')
//! ```
//!
//! Rozmiary list i liczniki klatek są nieznane przed końcem nagrania, więc nagłówek zapisujemy
//! z zerami, a [`AviWriter::finish`] wraca i je uzupełnia (stąd `Seek`).

use std::io::{self, Seek, SeekFrom, Write};

/// Największy rozmiar pliku, jaki zapisujemy (RIFF używa 32-bitowych offsetów; zostawiamy zapas).
pub const MAX_FILE_BYTES: u64 = 1_900_000_000;

/// Parametry strumieni.
#[derive(Clone, Copy, Debug)]
pub struct AviParams {
    pub width: u32,
    pub height: u32,
    /// Liczba klatek na sekundę jako ułamek `rate / scale`.
    pub fps_rate: u32,
    pub fps_scale: u32,
    pub audio_rate: u32,
    pub channels: u16,
}

struct IndexEntry {
    id: [u8; 4],
    flags: u32,
    offset: u32,
    size: u32,
}

pub struct AviWriter<W: Write + Seek> {
    w: W,
    p: AviParams,
    /// Bieżąca pozycja w pliku (liczymy sami, żeby nie wywoływać `seek` przy każdym fragmencie).
    pos: u64,
    movi_tag_pos: u64,
    movi_size_pos: u64,
    // Pozycje pól do uzupełnienia na końcu.
    patch_total_frames: u64,
    patch_max_bytes: u64,
    patch_video_len: u64,
    patch_audio_len: u64,
    patch_suggested: [u64; 3],
    index: Vec<IndexEntry>,
    video_frames: u32,
    audio_bytes: u64,
    max_chunk: u32,
}

fn put32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn put16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn patch32(v: &mut [u8], at: usize, x: u32) {
    v[at..at + 4].copy_from_slice(&x.to_le_bytes());
}

/// Otwiera listę (`LIST` + rozmiar + typ); zwraca pozycję pola rozmiaru.
fn begin_list(v: &mut Vec<u8>, kind: &[u8; 4]) -> usize {
    v.extend_from_slice(b"LIST");
    let at = v.len();
    put32(v, 0);
    v.extend_from_slice(kind);
    at
}

/// Zamyka listę: rozmiar obejmuje wszystko po polu rozmiaru.
fn end_list(v: &mut [u8], size_at: usize) {
    let size = (v.len() - (size_at + 4)) as u32;
    patch32(v, size_at, size);
}

impl<W: Write + Seek> AviWriter<W> {
    pub fn new(mut w: W, p: AviParams) -> io::Result<Self> {
        let mut h: Vec<u8> = Vec::with_capacity(4096);
        h.extend_from_slice(b"RIFF");
        put32(&mut h, 0); // rozmiar pliku – uzupełniany w finish()
        h.extend_from_slice(b"AVI ");

        let hdrl = begin_list(&mut h, b"hdrl");
        // --- avih (główny nagłówek) ---
        h.extend_from_slice(b"avih");
        put32(&mut h, 56);
        let rate = p.fps_rate.max(1) as u64;
        put32(
            &mut h,
            ((1_000_000u64 * p.fps_scale as u64 + rate / 2) / rate) as u32,
        ); // µs na klatkę (zaokrąglone)
        let patch_max_bytes = h.len() as u64;
        put32(&mut h, 0); // dwMaxBytesPerSec
        put32(&mut h, 0); // dwPaddingGranularity
        put32(&mut h, 0x10); // AVIF_HASINDEX
        let patch_total_frames = h.len() as u64;
        put32(&mut h, 0); // dwTotalFrames
        put32(&mut h, 0); // dwInitialFrames
        put32(&mut h, 2); // dwStreams
        let sug0 = h.len() as u64;
        put32(&mut h, 0); // dwSuggestedBufferSize
        put32(&mut h, p.width);
        put32(&mut h, p.height);
        for _ in 0..4 {
            put32(&mut h, 0); // zarezerwowane
        }

        // --- strumień wideo ---
        let strl_v = begin_list(&mut h, b"strl");
        h.extend_from_slice(b"strh");
        put32(&mut h, 56);
        h.extend_from_slice(b"vids");
        h.extend_from_slice(b"MJPG");
        put32(&mut h, 0); // flagi
        put16(&mut h, 0); // priorytet
        put16(&mut h, 0); // język
        put32(&mut h, 0); // dwInitialFrames
        put32(&mut h, p.fps_scale);
        put32(&mut h, p.fps_rate);
        put32(&mut h, 0); // dwStart
        let patch_video_len = h.len() as u64;
        put32(&mut h, 0); // dwLength (liczba klatek)
        let sug1 = h.len() as u64;
        put32(&mut h, 0); // dwSuggestedBufferSize
        put32(&mut h, 0xFFFF_FFFF); // jakość domyślna
        put32(&mut h, 0); // dwSampleSize (0 = zmienny)
        put16(&mut h, 0);
        put16(&mut h, 0);
        put16(&mut h, p.width as u16);
        put16(&mut h, p.height as u16);
        h.extend_from_slice(b"strf");
        put32(&mut h, 40);
        put32(&mut h, 40); // biSize
        put32(&mut h, p.width);
        put32(&mut h, p.height);
        put16(&mut h, 1);
        put16(&mut h, 24);
        h.extend_from_slice(b"MJPG");
        put32(&mut h, p.width * p.height * 3);
        put32(&mut h, 0);
        put32(&mut h, 0);
        put32(&mut h, 0);
        put32(&mut h, 0);
        end_list(&mut h, strl_v);

        // --- strumień audio (PCM 16-bit) ---
        let block_align = p.channels as u32 * 2;
        let byte_rate = p.audio_rate * block_align;
        let strl_a = begin_list(&mut h, b"strl");
        h.extend_from_slice(b"strh");
        put32(&mut h, 56);
        h.extend_from_slice(b"auds");
        put32(&mut h, 0); // brak kodeka
        put32(&mut h, 0);
        put16(&mut h, 0);
        put16(&mut h, 0);
        put32(&mut h, 0);
        put32(&mut h, block_align); // dwScale
        put32(&mut h, byte_rate); // dwRate
        put32(&mut h, 0);
        let patch_audio_len = h.len() as u64;
        put32(&mut h, 0); // dwLength (liczba bloków próbek)
        let sug2 = h.len() as u64;
        put32(&mut h, 0);
        put32(&mut h, 0xFFFF_FFFF);
        put32(&mut h, block_align); // dwSampleSize
        put16(&mut h, 0);
        put16(&mut h, 0);
        put16(&mut h, 0);
        put16(&mut h, 0);
        h.extend_from_slice(b"strf");
        put32(&mut h, 16);
        put16(&mut h, 1); // WAVE_FORMAT_PCM
        put16(&mut h, p.channels);
        put32(&mut h, p.audio_rate);
        put32(&mut h, byte_rate);
        put16(&mut h, block_align as u16);
        put16(&mut h, 16);
        end_list(&mut h, strl_a);
        end_list(&mut h, hdrl);

        let movi = begin_list(&mut h, b"movi");
        let movi_size_pos = movi as u64;
        let movi_tag_pos = (movi + 4) as u64; // tu leży napis 'movi'
        w.write_all(&h)?;
        Ok(Self {
            w,
            p,
            pos: h.len() as u64,
            movi_tag_pos,
            movi_size_pos,
            patch_total_frames,
            patch_max_bytes,
            patch_video_len,
            patch_audio_len,
            patch_suggested: [sug0, sug1, sug2],
            index: Vec::new(),
            video_frames: 0,
            audio_bytes: 0,
            max_chunk: 0,
        })
    }

    /// Liczba bajtów zapisanych dotąd (z indeksem, który dojdzie na końcu, byłoby nieco więcej).
    pub fn bytes_written(&self) -> u64 {
        self.pos + self.index.len() as u64 * 16
    }

    fn chunk(&mut self, id: &[u8; 4], flags: u32, data: &[u8]) -> io::Result<()> {
        let size = data.len() as u32;
        self.index.push(IndexEntry {
            id: *id,
            flags,
            offset: (self.pos - self.movi_tag_pos) as u32,
            size,
        });
        self.w.write_all(id)?;
        self.w.write_all(&size.to_le_bytes())?;
        self.w.write_all(data)?;
        let pad = size & 1;
        if pad == 1 {
            self.w.write_all(&[0])?;
        }
        self.pos += 8 + size as u64 + pad as u64;
        self.max_chunk = self.max_chunk.max(size);
        Ok(())
    }

    /// Dodaje klatkę wideo (kompletny plik JPEG).
    pub fn write_video(&mut self, jpeg: &[u8]) -> io::Result<()> {
        self.chunk(b"00dc", 0x10, jpeg)?;
        self.video_frames += 1;
        Ok(())
    }

    /// Dodaje próbki audio (PCM 16-bit little-endian, przeplot kanałów).
    pub fn write_audio(&mut self, pcm: &[u8]) -> io::Result<()> {
        if pcm.is_empty() {
            return Ok(());
        }
        self.chunk(b"01wb", 0x10, pcm)?;
        self.audio_bytes += pcm.len() as u64;
        Ok(())
    }

    pub fn video_frames(&self) -> u32 {
        self.video_frames
    }

    /// Kończy plik: zapisuje indeks i uzupełnia rozmiary w nagłówku. Zwraca końcowy rozmiar.
    pub fn finish(mut self) -> io::Result<(W, u64)> {
        let mut idx = Vec::with_capacity(8 + self.index.len() * 16);
        idx.extend_from_slice(b"idx1");
        put32(&mut idx, self.index.len() as u32 * 16);
        for e in &self.index {
            idx.extend_from_slice(&e.id);
            put32(&mut idx, e.flags);
            put32(&mut idx, e.offset);
            put32(&mut idx, e.size);
        }
        let movi_end = self.pos;
        self.w.write_all(&idx)?;
        let total = self.pos + idx.len() as u64;

        let set = |w: &mut W, at: u64, v: u32| -> io::Result<()> {
            w.seek(SeekFrom::Start(at))?;
            w.write_all(&v.to_le_bytes())
        };
        set(&mut self.w, 4, (total - 8) as u32)?;
        set(
            &mut self.w,
            self.movi_size_pos,
            (movi_end - (self.movi_size_pos + 4)) as u32,
        )?;
        set(&mut self.w, self.patch_total_frames, self.video_frames)?;
        set(&mut self.w, self.patch_video_len, self.video_frames)?;
        let block_align = self.p.channels as u64 * 2;
        set(
            &mut self.w,
            self.patch_audio_len,
            (self.audio_bytes / block_align.max(1)) as u32,
        )?;
        for at in self.patch_suggested {
            set(&mut self.w, at, self.max_chunk)?;
        }
        let secs =
            self.video_frames as f64 * self.p.fps_scale as f64 / self.p.fps_rate.max(1) as f64;
        let max_rate = if secs > 0.0 {
            (total as f64 / secs) as u32
        } else {
            0
        };
        set(&mut self.w, self.patch_max_bytes, max_rate)?;
        self.w.seek(SeekFrom::Start(total))?;
        self.w.flush()?;
        Ok((self.w, total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    fn find(b: &[u8], tag: &[u8; 4]) -> usize {
        b.windows(4)
            .position(|w| w == tag)
            .unwrap_or_else(|| panic!("brak {:?}", std::str::from_utf8(tag)))
    }

    fn sample_file() -> (Vec<u8>, u64) {
        let p = AviParams {
            width: 480,
            height: 320,
            fps_rate: 5_972_750,
            fps_scale: 100_000,
            audio_rate: 48_000,
            channels: 2,
        };
        let mut a = AviWriter::new(Cursor::new(Vec::new()), p).unwrap();
        a.write_video(&[1, 2, 3]).unwrap(); // rozmiar nieparzysty → bajt dopełnienia
        a.write_audio(&[0; 8]).unwrap();
        a.write_video(&[4, 5, 6, 7]).unwrap();
        a.write_audio(&[]).unwrap(); // pusty fragment jest pomijany
        a.write_video(&[8]).unwrap();
        a.write_audio(&[9; 4]).unwrap();
        let (w, total) = a.finish().unwrap();
        (w.into_inner(), total)
    }

    #[test]
    fn header_sizes_match_the_real_file() {
        let (b, total) = sample_file();
        assert_eq!(&b[..4], b"RIFF");
        assert_eq!(&b[8..12], b"AVI ");
        assert_eq!(b.len() as u64, total);
        assert_eq!(u32_at(&b, 4) as usize, b.len() - 8);
        // LIST hdrl obejmuje dokładnie nagłówki aż do LIST movi.
        let hdrl_size = u32_at(&b, 16) as usize;
        assert_eq!(&b[12..16], b"LIST");
        assert_eq!(&b[20 + hdrl_size..24 + hdrl_size], b"LIST");
        let movi = 20 + hdrl_size;
        assert_eq!(&b[movi + 8..movi + 12], b"movi");
        // LIST movi kończy się tuż przed idx1.
        let movi_size = u32_at(&b, movi + 4) as usize;
        assert_eq!(&b[movi + 8 + movi_size..movi + 12 + movi_size], b"idx1");
    }

    #[test]
    fn frame_counters_are_patched() {
        let (b, _) = sample_file();
        let avih = find(&b, b"avih") + 8;
        assert_eq!(u32_at(&b, avih), 16743); // µs na klatkę
        assert_eq!(u32_at(&b, avih + 16), 3); // dwTotalFrames
        assert_eq!(u32_at(&b, avih + 24), 2); // dwStreams
        assert_eq!(u32_at(&b, avih + 32), 480);
        // dwLength leży 32 bajty za napisem typu strumienia (type, handler, flagi, prio/język,
        // initial, scale, rate, start, length).
        assert_eq!(u32_at(&b, find(&b, b"vids") + 32), 3);
        assert_eq!(
            u32_at(&b, find(&b, b"auds") + 32),
            3,
            "12 bajtów PCM = 3 bloki stereo 16-bit"
        );
    }

    #[test]
    fn index_points_at_the_matching_chunks() {
        let (b, _) = sample_file();
        let idx = find(&b, b"idx1");
        let n = u32_at(&b, idx + 4) as usize / 16;
        assert_eq!(n, 5, "3 klatki + 2 niepuste fragmenty audio");
        let movi_tag = find(&b, b"movi");
        let mut ids = Vec::new();
        for i in 0..n {
            let e = idx + 8 + i * 16;
            let (offset, size) = (u32_at(&b, e + 8) as usize, u32_at(&b, e + 12));
            let at = movi_tag + offset;
            assert_eq!(&b[at..at + 4], &b[e..e + 4], "id fragmentu #{i}");
            assert_eq!(u32_at(&b, at + 4), size, "rozmiar fragmentu #{i}");
            ids.push(String::from_utf8_lossy(&b[e..e + 4]).into_owned());
        }
        assert_eq!(ids, ["00dc", "01wb", "00dc", "00dc", "01wb"]);
    }

    #[test]
    fn odd_chunks_are_padded_to_even_offsets() {
        let (b, _) = sample_file();
        let idx = find(&b, b"idx1");
        for i in 0..5 {
            assert_eq!(
                u32_at(&b, idx + 8 + i * 16 + 8) % 2,
                0,
                "offset fragmentu #{i} musi być parzysty"
            );
        }
    }
}
