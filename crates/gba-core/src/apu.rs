//! APU: 4 PSG channels (2× square, wave, noise) + 2 Direct Sound channels (FIFO A/B).
//!
//! The output is stereo `f32` in the range −1..1 at [`SAMPLE_RATE`]
//! (one sample every 256 CPU cycles). The sound registers live in the I/O array
//! of the bus; `Apu` receives it on every write and when generating samples.

use std::collections::VecDeque;

use crate::state::{Snapshot, StateReader, StateWriter};

pub const SAMPLE_RATE: u32 = 65_536;
const CYCLES_PER_SAMPLE: u32 = 256;
/// Granularity of the channel simulation; 4 steps per sample give averaging (less aliasing).
const SLICE: u32 = 64;
const FRAME_SEQ_CYCLES: u32 = 32_768; // 512 Hz

#[inline]
fn io16(io: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([io[off], io[off + 1]])
}

const DUTY: [u8; 4] = [0b0000_0001, 0b1000_0001, 0b1000_0111, 0b0111_1110];

#[derive(Default)]
struct Envelope {
    volume: u8,
    initial: u8,
    increase: bool,
    period: u8,
    timer: u8,
}

impl Envelope {
    fn load(&mut self, reg: u16) {
        self.period = ((reg >> 8) & 7) as u8;
        self.increase = reg & 0x0800 != 0;
        self.initial = (reg >> 12) as u8;
    }

    fn trigger(&mut self) {
        self.volume = self.initial;
        self.timer = self.period;
    }

    fn dac_on(&self) -> bool {
        self.initial != 0 || self.increase
    }

    fn clock(&mut self) {
        if self.period == 0 {
            return;
        }
        if self.timer > 0 {
            self.timer -= 1;
        }
        if self.timer == 0 {
            self.timer = self.period;
            if self.increase && self.volume < 15 {
                self.volume += 1;
            } else if !self.increase && self.volume > 0 {
                self.volume -= 1;
            }
        }
    }
}

#[derive(Default)]
struct Square {
    enabled: bool,
    duty: u8,
    length: u16,
    length_enable: bool,
    freq: u16,
    timer: i32,
    step: u8,
    env: Envelope,
    // sweep (channel 1 only)
    sweep_shift: u8,
    sweep_decrease: bool,
    sweep_period: u8,
    sweep_timer: u8,
    sweep_shadow: u16,
    sweep_active: bool,
}

impl Square {
    fn period(&self) -> i32 {
        (2048 - self.freq as i32) * 16
    }

    fn trigger(&mut self) {
        self.enabled = self.env.dac_on();
        if self.length == 0 {
            self.length = 64;
        }
        self.timer = self.period();
        self.env.trigger();
        self.sweep_shadow = self.freq;
        self.sweep_timer = if self.sweep_period == 0 {
            8
        } else {
            self.sweep_period
        };
        self.sweep_active = self.sweep_period != 0 || self.sweep_shift != 0;
        if self.sweep_shift != 0 && self.sweep_calc() > 2047 {
            self.enabled = false;
        }
    }

    fn sweep_calc(&self) -> u16 {
        let delta = self.sweep_shadow >> self.sweep_shift;
        if self.sweep_decrease {
            self.sweep_shadow.wrapping_sub(delta)
        } else {
            self.sweep_shadow + delta
        }
    }

    fn clock_sweep(&mut self) {
        if !self.sweep_active {
            return;
        }
        if self.sweep_timer > 0 {
            self.sweep_timer -= 1;
        }
        if self.sweep_timer == 0 {
            self.sweep_timer = if self.sweep_period == 0 {
                8
            } else {
                self.sweep_period
            };
            if self.sweep_period != 0 {
                let new = self.sweep_calc();
                if new > 2047 {
                    self.enabled = false;
                } else if self.sweep_shift != 0 {
                    self.sweep_shadow = new;
                    self.freq = new;
                    if self.sweep_calc() > 2047 {
                        self.enabled = false;
                    }
                }
            }
        }
    }

    fn clock_length(&mut self) {
        if self.length_enable && self.length > 0 {
            self.length -= 1;
            if self.length == 0 {
                self.enabled = false;
            }
        }
    }

    fn advance(&mut self, cycles: i32) {
        self.timer -= cycles;
        while self.timer <= 0 {
            self.timer += self.period().max(16);
            self.step = (self.step + 1) & 7;
        }
    }

    fn output(&self) -> u8 {
        if self.enabled && DUTY[self.duty as usize] >> self.step & 1 != 0 {
            self.env.volume
        } else {
            0
        }
    }
}

#[derive(Default)]
struct Wave {
    enabled: bool,
    dac: bool,
    two_banks: bool,
    bank: usize,
    length: u16,
    length_enable: bool,
    volume_code: u8,
    force_75: bool,
    freq: u16,
    timer: i32,
    pos: u8,
}

impl Wave {
    fn period(&self) -> i32 {
        ((2048 - self.freq as i32) * 8).max(8)
    }

    fn clock_length(&mut self) {
        if self.length_enable && self.length > 0 {
            self.length -= 1;
            if self.length == 0 {
                self.enabled = false;
            }
        }
    }

    fn advance(&mut self, cycles: i32) {
        self.timer -= cycles;
        let len = if self.two_banks { 64 } else { 32 };
        while self.timer <= 0 {
            self.timer += self.period();
            self.pos = (self.pos + 1) % len;
        }
    }

    fn output(&self, ram: &[[u8; 16]; 2]) -> u8 {
        if !self.enabled || !self.dac {
            return 0;
        }
        let (bank, idx) = if self.two_banks {
            ((self.pos / 32) as usize, (self.pos % 32) as usize)
        } else {
            (self.bank, self.pos as usize)
        };
        let byte = ram[bank][idx / 2];
        let nibble = if idx % 2 == 0 { byte >> 4 } else { byte & 0xF };
        if self.force_75 {
            return nibble * 3 / 4;
        }
        match self.volume_code {
            0 => 0,
            1 => nibble,
            2 => nibble >> 1,
            _ => nibble >> 2,
        }
    }
}

#[derive(Default)]
struct Noise {
    enabled: bool,
    length: u16,
    length_enable: bool,
    env: Envelope,
    divisor: u8,
    width7: bool,
    shift: u8,
    lfsr: u16,
    timer: i32,
}

impl Noise {
    fn period(&self) -> i32 {
        const DIV: [i32; 8] = [8, 16, 32, 48, 64, 80, 96, 112];
        (DIV[self.divisor as usize] * 4) << self.shift.min(15)
    }

    fn trigger(&mut self) {
        self.enabled = self.env.dac_on();
        if self.length == 0 {
            self.length = 64;
        }
        self.lfsr = 0x7FFF;
        self.timer = self.period();
        self.env.trigger();
    }

    fn clock_length(&mut self) {
        if self.length_enable && self.length > 0 {
            self.length -= 1;
            if self.length == 0 {
                self.enabled = false;
            }
        }
    }

    fn advance(&mut self, cycles: i32) {
        self.timer -= cycles;
        while self.timer <= 0 {
            self.timer += self.period();
            let xor = (self.lfsr & 1) ^ ((self.lfsr >> 1) & 1);
            self.lfsr = (self.lfsr >> 1) | (xor << 14);
            if self.width7 {
                self.lfsr = (self.lfsr & !0x40) | (xor << 6);
            }
        }
    }

    fn output(&self) -> u8 {
        if self.enabled && self.lfsr & 1 == 0 {
            self.env.volume
        } else {
            0
        }
    }
}

/// Direct Sound FIFO queue (32 bytes, signed 8-bit samples).
#[derive(Default)]
struct Fifo {
    queue: VecDeque<i8>,
    current: i8,
}

impl Fifo {
    fn push(&mut self, byte: u8) {
        if self.queue.len() < 32 {
            self.queue.push_back(byte as i8);
        }
    }

    fn reset(&mut self) {
        self.queue.clear();
        self.current = 0;
    }

    /// Takes the next sample (on timer overflow). `true` = more data must be sent by DMA.
    fn pop(&mut self) -> bool {
        if let Some(s) = self.queue.pop_front() {
            self.current = s;
        }
        self.queue.len() <= 16
    }
}

pub struct Apu {
    /// Stereo samples (L, R, L, R, …) waiting to be collected by the frontend.
    pub out: Vec<f32>,
    sq1: Square,
    sq2: Square,
    wave: Wave,
    noise: Noise,
    fifo: [Fifo; 2],
    wave_ram: [[u8; 16]; 2],
    pending: u32,
    seq_cycles: u32,
    seq_step: u8,
    sample_cycles: u32,
    acc: [u32; 4],
    /// How many PSG slices have been summed in `acc` since the last mixer sample.
    acc_slices: u32,
    /// Cycles since the last mixer sample (its period follows from SOUNDBIAS).
    mix_cycles: u32,
    /// Sum and number of mixer samples since the last output sample, and the last sample.
    win_sum: [f32; 2],
    win_n: u32,
    hold: [f32; 2],
    hp_prev_in: [f32; 2],
    hp_prev_out: [f32; 2],
}

impl Default for Apu {
    fn default() -> Self {
        Self::new()
    }
}

impl Apu {
    pub fn new() -> Self {
        Self {
            out: Vec::new(),
            sq1: Square::default(),
            sq2: Square::default(),
            wave: Wave::default(),
            noise: Noise {
                lfsr: 0x7FFF,
                ..Noise::default()
            },
            fifo: [Fifo::default(), Fifo::default()],
            wave_ram: [[0; 16]; 2],
            pending: 0,
            seq_cycles: 0,
            seq_step: 0,
            sample_cycles: 0,
            acc: [0; 4],
            acc_slices: 0,
            mix_cycles: 0,
            win_sum: [0.0; 2],
            win_n: 0,
            hold: [0.0; 2],
            hp_prev_in: [0.0; 2],
            hp_prev_out: [0.0; 2],
        }
    }

    /// Channel status bits for reading SOUNDCNT_X (bits 0..3).
    pub fn status(&self) -> u8 {
        self.sq1.enabled as u8
            | (self.sq2.enabled as u8) << 1
            | (self.wave.enabled as u8) << 2
            | (self.noise.enabled as u8) << 3
    }

    // ---- FIFO ----------------------------------------------------------------

    pub fn fifo_write(&mut self, which: usize, byte: u8) {
        self.fifo[which].push(byte);
    }

    /// Overflow of timer `timer` (0/1): takes samples from the FIFOs that use it.
    /// Returns which FIFOs need DMA.
    pub fn on_timer_overflow(&mut self, timer: usize, io: &[u8]) -> [bool; 2] {
        let cnt_h = io16(io, 0x82);
        let mut need = [false; 2];
        if io16(io, 0x84) & 0x80 == 0 {
            return need;
        }
        for (i, n) in need.iter_mut().enumerate() {
            let select = (cnt_h >> (if i == 0 { 10 } else { 14 })) & 1;
            if select as usize == timer {
                *n = self.fifo[i].pop();
            }
        }
        need
    }

    // ---- Wave RAM -----------------------------------------------------------------

    /// The wave RAM accessible to the CPU is the bank that is *not* being played.
    pub fn wave_ram_read(&self, offset: usize, io: &[u8]) -> u8 {
        let bank = 1 - self.playing_bank(io);
        self.wave_ram[bank][offset & 15]
    }

    pub fn wave_ram_write(&mut self, offset: usize, value: u8, io: &[u8]) {
        let bank = 1 - self.playing_bank(io);
        self.wave_ram[bank][offset & 15] = value;
    }

    fn playing_bank(&self, io: &[u8]) -> usize {
        ((io16(io, 0x70) >> 6) & 1) as usize
    }

    // ---- register writes -------------------------------------------------------------

    /// Called after a byte is written at `off` (offset within I/O, 0x60..=0x88).
    pub fn on_register_write(&mut self, off: usize, io: &[u8]) {
        let high = off & 1 == 1;
        match off & !1 {
            0x60 => {
                let v = io16(io, 0x60);
                self.sq1.sweep_shift = (v & 7) as u8;
                self.sq1.sweep_decrease = v & 8 != 0;
                self.sq1.sweep_period = ((v >> 4) & 7) as u8;
            }
            0x62 => Self::write_square_cnt(&mut self.sq1, io16(io, 0x62)),
            0x64 => Self::write_square_freq(&mut self.sq1, io16(io, 0x64), high),
            0x68 => Self::write_square_cnt(&mut self.sq2, io16(io, 0x68)),
            0x6C => Self::write_square_freq(&mut self.sq2, io16(io, 0x6C), high),
            0x70 => {
                let v = io16(io, 0x70);
                self.wave.two_banks = v & 0x20 != 0;
                self.wave.bank = ((v >> 6) & 1) as usize;
                self.wave.dac = v & 0x80 != 0;
                if !self.wave.dac {
                    self.wave.enabled = false;
                }
            }
            0x72 => {
                let v = io16(io, 0x72);
                self.wave.length = 256 - (v & 0xFF);
                self.wave.volume_code = ((v >> 13) & 3) as u8;
                self.wave.force_75 = v & 0x8000 != 0;
            }
            0x74 => {
                let v = io16(io, 0x74);
                self.wave.freq = v & 0x7FF;
                self.wave.length_enable = v & 0x4000 != 0;
                if high && v & 0x8000 != 0 {
                    self.wave.enabled = self.wave.dac;
                    if self.wave.length == 0 {
                        self.wave.length = 256;
                    }
                    self.wave.timer = self.wave.period();
                    self.wave.pos = 0;
                }
            }
            0x78 => {
                let v = io16(io, 0x78);
                self.noise.length = 64 - (v & 0x3F);
                self.noise.env.load(v);
            }
            0x7C => {
                let v = io16(io, 0x7C);
                self.noise.divisor = (v & 7) as u8;
                self.noise.width7 = v & 8 != 0;
                self.noise.shift = ((v >> 4) & 0xF) as u8;
                self.noise.length_enable = v & 0x4000 != 0;
                if high && v & 0x8000 != 0 {
                    self.noise.trigger();
                }
            }
            0x82 => {
                let v = io16(io, 0x82);
                if v & 0x0800 != 0 {
                    self.fifo[0].reset();
                }
                if v & 0x8000 != 0 {
                    self.fifo[1].reset();
                }
            }
            0x84 if io16(io, 0x84) & 0x80 == 0 => {
                // Turning the APU power off clears the PSG channels.
                self.sq1.enabled = false;
                self.sq2.enabled = false;
                self.wave.enabled = false;
                self.noise.enabled = false;
            }
            _ => {}
        }
    }

    fn write_square_cnt(sq: &mut Square, v: u16) {
        sq.duty = ((v >> 6) & 3) as u8;
        sq.length = 64 - (v & 0x3F);
        sq.env.load(v);
        if !sq.env.dac_on() {
            sq.enabled = false;
        }
    }

    fn write_square_freq(sq: &mut Square, v: u16, high: bool) {
        sq.freq = v & 0x7FF;
        sq.length_enable = v & 0x4000 != 0;
        if high && v & 0x8000 != 0 {
            sq.trigger();
        }
    }

    // ---- sound generation ---------------------------------------------------------------

    pub fn advance(&mut self, cycles: u32, io: &[u8]) {
        self.pending += cycles;
        while self.pending >= SLICE {
            self.pending -= SLICE;
            self.tick(io);
        }
    }

    fn tick(&mut self, io: &[u8]) {
        let powered = io16(io, 0x84) & 0x80 != 0;

        self.seq_cycles += SLICE;
        if self.seq_cycles >= FRAME_SEQ_CYCLES {
            self.seq_cycles -= FRAME_SEQ_CYCLES;
            if powered {
                self.clock_frame_sequencer();
            }
        }

        self.sq1.advance(SLICE as i32);
        self.sq2.advance(SLICE as i32);
        self.wave.advance(SLICE as i32);
        self.noise.advance(SLICE as i32);
        self.acc[0] += self.sq1.output() as u32;
        self.acc[1] += self.sq2.output() as u32;
        self.acc[2] += self.wave.output(&self.wave_ram) as u32;
        self.acc[3] += self.noise.output() as u32;

        self.acc_slices += 1;

        // The mixer samples the output every 512/256/128/64 cycles: bits 14–15 of SOUNDBIAS (GBATEK:
        // "GBA Sound Control Registers"). The faster, the lower the resolution: 9/8/7/6 bits.
        let res = (io16(io, 0x88) >> 14) & 3;
        let mix_period = 512 >> res;
        self.mix_cycles += SLICE;
        if self.mix_cycles >= mix_period {
            self.mix_cycles -= mix_period;
            let psg = self.acc.map(|a| a as f32 / self.acc_slices as f32);
            self.acc = [0; 4];
            self.acc_slices = 0;
            let (l, r) = self.mix(psg, io, powered);
            let levels = (256 >> res) as f32;
            self.hold = [l, r].map(|v| (v * levels).round() / levels);
            self.win_sum[0] += self.hold[0];
            self.win_sum[1] += self.hold[1];
            self.win_n += 1;
        }

        // The output has a fixed rate: we average the mixer samples in the window (at 32 kHz we
        // repeat the last one, which is what the converter does by holding the value).
        self.sample_cycles += SLICE;
        if self.sample_cycles >= CYCLES_PER_SAMPLE {
            self.sample_cycles -= CYCLES_PER_SAMPLE;
            let n = self.win_n.max(1) as f32;
            let (l, r) = if self.win_n == 0 {
                (self.hold[0], self.hold[1])
            } else {
                (self.win_sum[0] / n, self.win_sum[1] / n)
            };
            self.win_sum = [0.0; 2];
            self.win_n = 0;
            self.out.push(l);
            self.out.push(r);
        }
    }

    fn clock_frame_sequencer(&mut self) {
        let step = self.seq_step;
        self.seq_step = (self.seq_step + 1) & 7;
        if step & 1 == 0 {
            self.sq1.clock_length();
            self.sq2.clock_length();
            self.wave.clock_length();
            self.noise.clock_length();
        }
        if step == 2 || step == 6 {
            self.sq1.clock_sweep();
        }
        if step == 7 {
            self.sq1.env.clock();
            self.sq2.env.clock();
            self.noise.env.clock();
        }
    }

    fn mix(&mut self, psg: [f32; 4], io: &[u8], powered: bool) -> (f32, f32) {
        if !powered {
            return (0.0, 0.0);
        }
        let cnt_l = io16(io, 0x80);
        let cnt_h = io16(io, 0x82);
        let ratio = match cnt_h & 3 {
            0 => 0.25,
            1 => 0.5,
            _ => 1.0,
        };

        let side = |enable_shift: u32, volume: u16| {
            let mut sum = 0.0;
            for (i, v) in psg.iter().enumerate() {
                if cnt_l >> (enable_shift + i as u32) & 1 != 0 {
                    sum += v;
                }
            }
            sum / 60.0 * (volume as f32 + 1.0) / 8.0 * ratio
        };
        let mut left = side(12, (cnt_l >> 4) & 7);
        let mut right = side(8, cnt_l & 7);

        for (i, fifo) in self.fifo.iter().enumerate() {
            let vol = if cnt_h >> (2 + i) & 1 != 0 { 1.0 } else { 0.5 };
            let s = fifo.current as f32 / 128.0 * vol;
            let (r_bit, l_bit) = if i == 0 { (8, 9) } else { (12, 13) };
            if cnt_h >> r_bit & 1 != 0 {
                right += s;
            }
            if cnt_h >> l_bit & 1 != 0 {
                left += s;
            }
        }

        // A high-pass filter removes the DC component (the PSG is not centred).
        let hp = |x: f32, prev_in: &mut f32, prev_out: &mut f32| {
            let y = x - *prev_in + 0.998 * *prev_out;
            *prev_in = x;
            *prev_out = y;
            y
        };
        let l = hp(
            left * 0.5,
            &mut self.hp_prev_in[0],
            &mut self.hp_prev_out[0],
        );
        let r = hp(
            right * 0.5,
            &mut self.hp_prev_in[1],
            &mut self.hp_prev_out[1],
        );
        (l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0))
    }
}

impl Snapshot for Envelope {
    fn save(&self, w: &mut StateWriter) {
        w.u8(self.volume);
        w.u8(self.initial);
        w.bool(self.increase);
        w.u8(self.period);
        w.u8(self.timer);
    }

    fn load(&mut self, r: &mut StateReader) {
        self.volume = r.u8() & 15;
        self.initial = r.u8() & 15;
        self.increase = r.bool();
        self.period = r.u8() & 7;
        self.timer = r.u8() & 7;
    }
}

impl Snapshot for Square {
    fn save(&self, w: &mut StateWriter) {
        w.bool(self.enabled);
        w.u8(self.duty);
        w.u16(self.length);
        w.bool(self.length_enable);
        w.u16(self.freq);
        w.i32(self.timer);
        w.u8(self.step);
        self.env.save(w);
        w.u8(self.sweep_shift);
        w.bool(self.sweep_decrease);
        w.u8(self.sweep_period);
        w.u8(self.sweep_timer);
        w.u16(self.sweep_shadow);
        w.bool(self.sweep_active);
    }

    fn load(&mut self, r: &mut StateReader) {
        self.enabled = r.bool();
        self.duty = r.u8() & 3;
        self.length = r.u16() & 0x7F;
        self.length_enable = r.bool();
        self.freq = r.u16() & 0x7FF;
        self.timer = r.i32();
        self.step = r.u8() & 7;
        Snapshot::load(&mut self.env, r);
        self.sweep_shift = r.u8() & 7;
        self.sweep_decrease = r.bool();
        self.sweep_period = r.u8() & 7;
        self.sweep_timer = r.u8() & 15;
        self.sweep_shadow = r.u16() & 0x7FF;
        self.sweep_active = r.bool();
    }
}

impl Snapshot for Wave {
    fn save(&self, w: &mut StateWriter) {
        w.bool(self.enabled);
        w.bool(self.dac);
        w.bool(self.two_banks);
        w.u8(self.bank as u8);
        w.u16(self.length);
        w.bool(self.length_enable);
        w.u8(self.volume_code);
        w.bool(self.force_75);
        w.u16(self.freq);
        w.i32(self.timer);
        w.u8(self.pos);
    }

    fn load(&mut self, r: &mut StateReader) {
        self.enabled = r.bool();
        self.dac = r.bool();
        self.two_banks = r.bool();
        self.bank = (r.u8() & 1) as usize;
        self.length = r.u16() & 0x1FF;
        self.length_enable = r.bool();
        self.volume_code = r.u8() & 3;
        self.force_75 = r.bool();
        self.freq = r.u16() & 0x7FF;
        self.timer = r.i32();
        self.pos = r.u8() & 63;
    }
}

impl Snapshot for Noise {
    fn save(&self, w: &mut StateWriter) {
        w.bool(self.enabled);
        w.u16(self.length);
        w.bool(self.length_enable);
        self.env.save(w);
        w.u8(self.divisor);
        w.bool(self.width7);
        w.u8(self.shift);
        w.u16(self.lfsr);
        w.i32(self.timer);
    }

    fn load(&mut self, r: &mut StateReader) {
        self.enabled = r.bool();
        self.length = r.u16() & 0x7F;
        self.length_enable = r.bool();
        Snapshot::load(&mut self.env, r);
        self.divisor = r.u8() & 7;
        self.width7 = r.bool();
        self.shift = r.u8() & 15;
        self.lfsr = r.u16() & 0x7FFF;
        self.timer = r.i32();
    }
}

impl Snapshot for Fifo {
    fn save(&self, w: &mut StateWriter) {
        let bytes: Vec<u8> = self.queue.iter().map(|&s| s as u8).collect();
        w.vec(&bytes);
        w.u8(self.current as u8);
    }

    fn load(&mut self, r: &mut StateReader) {
        self.queue = r.vec().into_iter().take(32).map(|b| b as i8).collect();
        self.current = r.u8() as i8;
    }
}

impl Snapshot for Apu {
    /// The `out` buffer (samples not yet sent) is not part of the state.
    fn save(&self, w: &mut StateWriter) {
        self.sq1.save(w);
        self.sq2.save(w);
        self.wave.save(w);
        self.noise.save(w);
        self.fifo.iter().for_each(|f| f.save(w));
        self.wave_ram.iter().for_each(|b| w.bytes(b));
        w.u32(self.pending);
        w.u32(self.seq_cycles);
        w.u8(self.seq_step);
        w.u32(self.sample_cycles);
        self.acc.iter().for_each(|&a| w.u32(a));
        w.u32(self.acc_slices);
        w.u32(self.mix_cycles);
        w.u32(self.win_n);
        self.win_sum
            .iter()
            .chain(&self.hold)
            .for_each(|v| w.u32(v.to_bits()));
        self.hp_prev_in
            .iter()
            .chain(&self.hp_prev_out)
            .for_each(|v| w.u32(v.to_bits()));
    }

    fn load(&mut self, r: &mut StateReader) {
        self.sq1.load(r);
        self.sq2.load(r);
        self.wave.load(r);
        self.noise.load(r);
        self.fifo.iter_mut().for_each(|f| f.load(r));
        self.wave_ram.iter_mut().for_each(|b| r.bytes_into(b));
        self.pending = r.u32() % SLICE;
        self.seq_cycles = r.u32() % FRAME_SEQ_CYCLES;
        self.seq_step = r.u8() & 7;
        self.sample_cycles = r.u32() % CYCLES_PER_SAMPLE;
        self.acc.iter_mut().for_each(|a| *a = r.u32());
        self.acc_slices = r.u32().min(8);
        self.mix_cycles = r.u32() % 512;
        self.win_n = r.u32().min(8);
        self.win_sum
            .iter_mut()
            .chain(&mut self.hold)
            .for_each(|v| *v = f32::from_bits(r.u32()));
        self.hp_prev_in
            .iter_mut()
            .chain(&mut self.hp_prev_out)
            .for_each(|v| *v = f32::from_bits(r.u32()));
        self.out.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set16(io: &mut [u8], off: usize, v: u16) {
        io[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn produces_one_stereo_sample_per_256_cycles() {
        let mut apu = Apu::new();
        let io = vec![0u8; 0x400];
        apu.advance(256 * 10, &io);
        assert_eq!(apu.out.len(), 20);
    }

    #[test]
    fn soundbias_resolution_keeps_output_rate_and_coarsens_levels() {
        for res in 0..4u16 {
            let mut apu = Apu::new();
            let mut io = vec![0u8; 0x400];
            set16(&mut io, 0x88, 0x0200 | res << 14);
            set16(&mut io, 0x84, 0x80);
            set16(&mut io, 0x80, 0xFF77);
            set16(&mut io, 0x82, 0x0002);
            set16(&mut io, 0x62, 0xF080);
            set16(&mut io, 0x64, 0x8400);
            apu.on_register_write(0x62, &io);
            apu.on_register_write(0x65, &io);
            apu.advance(256 * 40, &io);
            assert_eq!(apu.out.len(), 80, "fixed output rate at res={res}");
            // Mixer samples lie on a 1/(256 >> res) grid; the output averages 1, 1, 2 or 4 of them.
            let grid = ((256 >> res) * (1 << res.saturating_sub(1))) as f32;
            assert!(
                apu.out
                    .iter()
                    .all(|v| ((v * grid).round() - v * grid).abs() < 1e-3),
                "res={res}"
            );
        }
    }

    #[test]
    fn square_channel_makes_sound_after_trigger() {
        let mut apu = Apu::new();
        let mut io = vec![0u8; 0x400];
        set16(&mut io, 0x84, 0x80); // master on
        set16(&mut io, 0x80, 0xFF77); // all channels L/R, maximum volume
        set16(&mut io, 0x82, 0x0002); // PSG 100%
        set16(&mut io, 0x62, 0xF080); // duty 50%, volume 15, no envelope
        set16(&mut io, 0x64, 0x8400); // freq=0x400, trigger
        apu.on_register_write(0x62, &io);
        apu.on_register_write(0x65, &io);
        assert_eq!(apu.status() & 1, 1);
        apu.advance(512 * 200, &io);
        let max = apu.out.iter().cloned().fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(
            max > 0.01,
            "the channel should generate a signal, max={max}"
        );
    }

    #[test]
    fn length_counter_disables_channel() {
        let mut apu = Apu::new();
        let mut io = vec![0u8; 0x400];
        set16(&mut io, 0x84, 0x80);
        set16(&mut io, 0x62, 0xF03F); // length = 64-63 = 1 (≈ 1/256 s)
        set16(&mut io, 0x64, 0xC400); // trigger + length enable
        apu.on_register_write(0x62, &io);
        apu.on_register_write(0x65, &io);
        assert_eq!(apu.status() & 1, 1);
        apu.advance(FRAME_SEQ_CYCLES * 2, &io);
        assert_eq!(apu.status() & 1, 0);
    }

    #[test]
    fn fifo_pop_requests_dma_when_half_empty() {
        let mut apu = Apu::new();
        let mut io = vec![0u8; 0x400];
        set16(&mut io, 0x84, 0x80);
        set16(&mut io, 0x82, 0x0000); // FIFO A uses timer 0
        for b in 0..20u8 {
            apu.fifo_write(0, b);
        }
        assert_eq!(apu.on_timer_overflow(0, &io), [false, true]); // A: 19 > 16; B: empty
        for _ in 0..3 {
            apu.on_timer_overflow(0, &io);
        }
        assert!(apu.on_timer_overflow(0, &io)[0]);
        // Timer 1 does not serve FIFO A.
        assert!(!apu.on_timer_overflow(1, &io)[0]);
    }

    #[test]
    fn direct_sound_sample_reaches_output() {
        let mut apu = Apu::new();
        let mut io = vec![0u8; 0x400];
        set16(&mut io, 0x84, 0x80);
        set16(&mut io, 0x82, 0x0304); // A: 100%, L+R, timer 0
        apu.fifo_write(0, 0x40);
        apu.on_timer_overflow(0, &io);
        apu.advance(1024, &io);
        assert!(
            apu.out.iter().any(|&v| v > 0.1),
            "the Direct Sound sample did not reach the output"
        );
    }

    #[test]
    fn wave_ram_access_targets_inactive_bank() {
        let mut apu = Apu::new();
        let mut io = vec![0u8; 0x400];
        apu.wave_ram_write(3, 0xAB, &io); // bank 0 is played -> the CPU sees bank 1
        set16(&mut io, 0x70, 0x40); // bank 1 is played -> the CPU sees bank 0
        assert_eq!(apu.wave_ram_read(3, &io), 0);
        set16(&mut io, 0x70, 0x00);
        assert_eq!(apu.wave_ram_read(3, &io), 0xAB);
    }
}
