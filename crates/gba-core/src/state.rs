//! Serialisation of the emulator state (save states) and the rewind buffer.
//!
//! The format is our own, binary, little-endian, without external dependencies. Every
//! component implements [`Snapshot`]; `StateReader` has a "sticky" error (when the data runs
//! out it returns zeros and sets a flag), so the loading code does not need `?` on
//! every field: correctness is checked once at the end through [`StateReader::ok`].

use std::collections::VecDeque;

const MAGIC: &[u8; 4] = b"KVRZ";
/// Increase on every change of the save state layout.
pub const VERSION: u32 = 3;

pub struct StateWriter {
    pub buf: Vec<u8>,
}

impl Default for StateWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl StateWriter {
    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(0x8_0000),
        }
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn bool(&mut self, v: bool) {
        self.u8(v as u8);
    }

    /// Bytes of known length (without a prefix).
    pub fn bytes(&mut self, v: &[u8]) {
        self.buf.extend_from_slice(v);
    }

    /// Bytes of variable length (with a u32 prefix).
    pub fn vec(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.bytes(v);
    }
}

pub struct StateReader<'a> {
    data: &'a [u8],
    pos: usize,
    failed: bool,
}

impl<'a> StateReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            failed: false,
        }
    }

    /// Marks the read as failed (e.g. when the stored state does not match the current configuration).
    pub fn fail(&mut self) {
        self.failed = true;
    }

    /// Whether any unread byte is left; this is how an older state, without the fields
    /// later added at the end, is recognised.
    pub fn has_more(&self) -> bool {
        self.pos < self.data.len()
    }

    /// `true` if no read went past the data.
    pub fn ok(&self) -> bool {
        !self.failed
    }

    fn take(&mut self, n: usize) -> &'a [u8] {
        match self.data.get(self.pos..self.pos + n) {
            Some(s) => {
                self.pos += n;
                s
            }
            None => {
                self.failed = true;
                self.pos = self.data.len();
                &[]
            }
        }
    }

    pub fn u8(&mut self) -> u8 {
        self.take(1).first().copied().unwrap_or(0)
    }

    pub fn u16(&mut self) -> u16 {
        self.take(2).try_into().map(u16::from_le_bytes).unwrap_or(0)
    }

    pub fn u32(&mut self) -> u32 {
        self.take(4).try_into().map(u32::from_le_bytes).unwrap_or(0)
    }

    pub fn i32(&mut self) -> i32 {
        self.u32() as i32
    }

    pub fn bool(&mut self) -> bool {
        self.u8() != 0
    }

    /// Fills `out` with bytes from the stream (known length).
    pub fn bytes_into(&mut self, out: &mut [u8]) {
        let src = self.take(out.len());
        if src.len() == out.len() {
            out.copy_from_slice(src);
        }
    }

    pub fn vec(&mut self) -> Vec<u8> {
        let n = self.u32() as usize;
        if n > self.data.len() {
            self.failed = true;
            return Vec::new();
        }
        self.take(n).to_vec()
    }
}

/// A component that can save and restore its state.
pub trait Snapshot {
    fn save(&self, w: &mut StateWriter);
    fn load(&mut self, r: &mut StateReader);
}

// ---- CRC32 ---------------------------------------------------------------------------

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| {
        CRC_TABLE[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8)
    })
}

/// Adds a header (magic, version, ROM CRC, length and CRC of the data) to a raw state.
pub fn wrap(payload: &[u8], rom_crc: u32) -> Vec<u8> {
    let mut w = StateWriter::new();
    w.bytes(MAGIC);
    w.u32(VERSION);
    w.u32(rom_crc);
    w.u32(payload.len() as u32);
    w.u32(crc32(payload));
    w.bytes(payload);
    w.buf
}

/// Checks the header and returns the raw state data.
pub fn unwrap(file: &[u8], rom_crc: u32) -> Result<&[u8], String> {
    let mut r = StateReader::new(file);
    let mut magic = [0u8; 4];
    r.bytes_into(&mut magic);
    if &magic != MAGIC {
        return Err("this is not a Kvarz state file".into());
    }
    let version = r.u32();
    if version != VERSION {
        return Err(format!(
            "unsupported state version ({version}, expected {VERSION})"
        ));
    }
    if r.u32() != rom_crc {
        return Err("the state belongs to a different game".into());
    }
    let len = r.u32() as usize;
    let crc = r.u32();
    let payload = file
        .get(r.pos..r.pos + len)
        .ok_or("the state file is truncated")?;
    if crc32(payload) != crc {
        return Err("the state file is corrupted (bad checksum)".into());
    }
    Ok(payload)
}

// ---- rewind buffer -------------------------------------------------------------------------

/// Writes a value as LEB128.
fn put_varint(out: &mut Vec<u8>, mut v: usize) {
    while v >= 0x80 {
        out.push((v & 0x7F) as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn get_varint(data: &[u8], pos: &mut usize) -> usize {
    let (mut v, mut shift) = (0usize, 0);
    while let Some(&b) = data.get(*pos) {
        *pos += 1;
        v |= ((b & 0x7F) as usize) << shift;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    v
}

/// Compresses `a XOR b` (the shorter operand padded with zeros): pairs (length of a zero run, non-zero bytes).
fn encode_xor(a: &[u8], b: &[u8]) -> Vec<u8> {
    let n = a.len().max(b.len());
    let at = |s: &[u8], i: usize| s.get(i).copied().unwrap_or(0);
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let start = i;
        while i < n && at(a, i) == at(b, i) {
            i += 1;
        }
        let zeros = i - start;
        let lit_start = i;
        while i < n && at(a, i) != at(b, i) {
            i += 1;
        }
        put_varint(&mut out, zeros);
        put_varint(&mut out, i - lit_start);
        out.extend((lit_start..i).map(|k| at(a, k) ^ at(b, k)));
    }
    out
}

/// Restores `a` from `b` and a delta (`a = b XOR delta`), truncating to `a_len`.
fn decode_xor(b: &[u8], delta: &[u8], a_len: usize) -> Vec<u8> {
    let mut out = b.to_vec();
    out.resize(a_len.max(b.len()), 0);
    let (mut pos, mut i) = (0, 0);
    while pos < delta.len() {
        i += get_varint(delta, &mut pos);
        let lit = get_varint(delta, &mut pos);
        for k in 0..lit {
            out[i + k] ^= delta[pos + k];
        }
        pos += lit;
        i += lit;
    }
    out.truncate(a_len);
    out
}

struct Delta {
    older_len: usize,
    data: Vec<u8>,
}

/// History of states for rewinding. The newest state is kept whole, older ones as
/// compressed differences from the next one, which keeps memory use low.
pub struct Rewind {
    latest: Vec<u8>,
    deltas: VecDeque<Delta>,
    capacity: usize,
}

impl Rewind {
    pub fn new(capacity: usize) -> Self {
        Self {
            latest: Vec::new(),
            deltas: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    pub fn len(&self) -> usize {
        self.deltas.len()
    }

    pub fn is_empty(&self) -> bool {
        self.deltas.is_empty()
    }

    pub fn clear(&mut self) {
        self.latest.clear();
        self.deltas.clear();
    }

    /// Adds a new state as the newest.
    pub fn push(&mut self, state: Vec<u8>) {
        if !self.latest.is_empty() {
            let data = encode_xor(&self.latest, &state);
            self.deltas.push_back(Delta {
                older_len: self.latest.len(),
                data,
            });
            if self.deltas.len() > self.capacity {
                self.deltas.pop_front();
            }
        }
        self.latest = state;
    }

    /// Goes back by one state: returns the previous state and makes it the newest.
    pub fn pop(&mut self) -> Option<Vec<u8>> {
        let d = self.deltas.pop_back()?;
        let older = decode_xor(&self.latest, &d.data, d.older_len);
        self.latest = older.clone();
        Some(older)
    }

    /// Approximate memory use (bytes).
    pub fn memory_used(&self) -> usize {
        self.latest.len() + self.deltas.iter().map(|d| d.data.len()).sum::<usize>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_reader_roundtrip() {
        let mut w = StateWriter::new();
        w.u8(7);
        w.u16(0xBEEF);
        w.u32(0xDEAD_BEEF);
        w.i32(-5);
        w.bool(true);
        w.vec(&[1, 2, 3]);
        let mut r = StateReader::new(&w.buf);
        assert_eq!(
            (r.u8(), r.u16(), r.u32(), r.i32(), r.bool()),
            (7, 0xBEEF, 0xDEAD_BEEF, -5, true)
        );
        assert_eq!(r.vec(), vec![1, 2, 3]);
        assert!(r.ok());
    }

    #[test]
    fn reader_reports_truncation_without_panicking() {
        let mut r = StateReader::new(&[1, 2]);
        assert_eq!(r.u32(), 0);
        assert!(!r.ok());
        assert_eq!(r.vec(), Vec::<u8>::new());
    }

    #[test]
    fn crc32_matches_known_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn wrap_unwrap_detects_corruption_and_wrong_rom() {
        let file = wrap(&[1, 2, 3, 4], 0x1234);
        assert_eq!(unwrap(&file, 0x1234).unwrap(), &[1, 2, 3, 4]);
        assert!(
            unwrap(&file, 0x9999)
                .unwrap_err()
                .contains("different game")
        );
        let mut bad = file.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(unwrap(&bad, 0x1234).unwrap_err().contains("corrupted"));
        assert!(unwrap(&file[..10], 0x1234).is_err());
        assert!(unwrap(b"JUNKJUNKJUNKJUNKJUNKJUNK", 0).is_err());
    }

    #[test]
    fn xor_delta_roundtrip_with_different_lengths() {
        let a: Vec<u8> = (0..1000u32).map(|i| (i % 7) as u8).collect();
        let mut b = a.clone();
        b[10] ^= 0xFF;
        b[900] ^= 0x01;
        b.extend_from_slice(&[9, 9, 9]);
        let d = encode_xor(&a, &b);
        assert!(d.len() < 40, "the delta should be small, it is {}", d.len());
        assert_eq!(decode_xor(&b, &d, a.len()), a);
        // the other way round: the older state longer than the newer one
        let d2 = encode_xor(&b, &a);
        assert_eq!(decode_xor(&a, &d2, b.len()), b);
    }

    #[test]
    fn rewind_returns_states_in_reverse_order_and_respects_capacity() {
        let mut rw = Rewind::new(3);
        for i in 0..6u8 {
            rw.push(vec![i; 100]);
        }
        assert_eq!(rw.len(), 3);
        assert_eq!(rw.pop().unwrap(), vec![4; 100]);
        assert_eq!(rw.pop().unwrap(), vec![3; 100]);
        assert_eq!(rw.pop().unwrap(), vec![2; 100]);
        assert!(rw.pop().is_none());
    }
}
