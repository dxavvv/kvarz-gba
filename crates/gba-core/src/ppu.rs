//! PPU: renderer linia-po-linii (tryby 0–5, sprity, okna, alpha/jasność).
//!
//! Struktura nie zna magistrali: rejestry I/O i pamięci wideo dostaje jako
//! wycinki bajtów w momencie renderowania linii (na początku HBlank).

use crate::state::{Snapshot, StateReader, StateWriter};

pub const WIDTH: usize = 240;
pub const HEIGHT: usize = 160;
/// Cykli na linię: 1006 do początku HBlanku (flaga HBlank, przerwanie i DMA HBlank startują
/// w cyklu 1006 – 240 pikseli × 4 cykle = 960 plus 46 cykli opóźnienia kompozycji) i 226 w HBlanku.
pub const CYCLES_VISIBLE: u32 = 1006;
pub const CYCLES_LINE: u32 = 1232;
/// Opóźnienie (w cyklach) od początku linii do wyjścia pierwszego piksela z kompozytora.
pub const PIXEL_DELAY: u32 = 46;
pub const LINES_TOTAL: u16 = 228;

/// Wartość „przezroczystego" piksela w buforach warstw (bit 15 nie jest używany przez kolor).
const TRANSPARENT: u16 = 0x8000;

// offsety rejestrów I/O
const DISPCNT: usize = 0x00;
const BG0CNT: usize = 0x08;
const BG0HOFS: usize = 0x10;
const BG2PA: usize = 0x20;
const WIN0H: usize = 0x40;
const WININ: usize = 0x48;
const WINOUT: usize = 0x4A;
const MOSAIC: usize = 0x4C;
const BLDCNT: usize = 0x50;
const BLDALPHA: usize = 0x52;
const BLDY: usize = 0x54;

#[inline]
fn io16(io: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([io[off], io[off + 1]])
}

/// 28-bitowa liczba ze znakiem (rejestry BGxX/BGxY).
#[inline]
fn sext28(v: u32) -> i32 {
    ((v << 4) as i32) >> 4
}

#[inline]
fn io32(io: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([io[off], io[off + 1], io[off + 2], io[off + 3]])
}

/// Adres w 96 KiB VRAM: 0x18000..0x1FFFF jest lustrem 0x10000..0x17FFF.
#[inline]
fn vram_index(addr: usize) -> usize {
    let a = addr & 0x1_FFFF;
    if a >= 0x1_8000 { a - 0x8000 } else { a }
}

#[inline]
fn vram8(vram: &[u8], addr: usize) -> u8 {
    vram[vram_index(addr)]
}

#[inline]
fn vram16(vram: &[u8], addr: usize) -> u16 {
    let i = vram_index(addr & !1);
    u16::from_le_bytes([vram[i], vram[i + 1]])
}

#[inline]
fn pal16(pal: &[u8], index: usize) -> u16 {
    let i = (index * 2) & 0x3FE;
    u16::from_le_bytes([pal[i], pal[i + 1]]) & 0x7FFF
}

/// BGR555 → 0x00RRGGBB.
#[inline]
fn to_rgb(c: u16) -> u32 {
    let expand = |v: u16| {
        let v = (v & 31) as u32;
        (v << 3) | (v >> 2)
    };
    (expand(c) << 16) | (expand(c >> 5) << 8) | expand(c >> 10)
}

/// Sprity wyrenderowane do jednej linii.
struct ObjLine {
    /// Indeks w palecie (256..511) nieprzezroczystego piksela; 0 = brak piksela.
    idx: [u16; WIDTH],
    prio: [u8; WIDTH],
    /// Piksel pochodzi od sprite'a z mozaiką (także przezroczysty piksel takiego sprite'a ustawia flagę).
    mosaic: [bool; WIDTH],
    semi: [bool; WIDTH],
    window: [bool; WIDTH],
}

/// Piksel sprite'a po zatrzasku mozaiki poziomej (trzymany między fragmentami linii).
#[derive(Clone, Copy, Default)]
struct ObjPixel {
    idx: u16,
    prio: u8,
    mosaic: bool,
    semi: bool,
}

pub struct Ppu {
    /// Klatka w formacie 0x00RRGGBB, `WIDTH * HEIGHT` pikseli.
    pub framebuffer: Vec<u32>,
    pub vcount: u16,
    /// Cykl w obrębie bieżącej linii (0..1232).
    pub cycle: u32,
    pub hblank: bool,
    /// Wewnętrzne punkty odniesienia BG2/BG3 na początku bieżącej linii (24.8, ze znakiem).
    ref_x: [i32; 2],
    ref_y: [i32; 2],
    /// Zapis do BGxX/BGxY od ostatniego przeładowania: wartość z rejestru zastąpi punkt odniesienia
    /// na początku następnej linii (zamiast dodania PB/PD).
    ref_x_written: [bool; 2],
    ref_y_written: [bool; 2],
    /// Ile pikseli bieżącej linii jest już w `framebuffer` (renderowanie „na żądanie" w trakcie linii).
    x_done: usize,
    /// Bieżące położenie w teksturze dla BG2/BG3, przesuwane o PA/PC z każdym pikselem.
    walk: [Walker; 2],
    /// DISPCNT „zatrzaśnięty" co linię w cyklu 40 (3-elementowy rejestr przesuwny): bity włączenia
    /// teł działają dopiero po ~2 liniach od zapisu, a wyłączenie – natychmiast
    /// (nba hw-test: ppu/dispcnt-latch; to samo robi NanoBoyAdvance).
    dispcnt_latch: [u16; 3],
    /// Maska diagnostyczna warstw (bity 8–12 jak w DISPCNT): wyłączone bity ukrywają BG0–3 i OBJ.
    /// Domyślnie wszystkie włączone; nie wchodzi w stan zapisu.
    pub layer_mask: u16,
    /// Pomija rysowanie pikseli (turbo: wyświetlamy co N-tą klatkę). Nie wchodzi w stan zapisu.
    pub skip_render: bool,
    /// Ostatni zatrzaśnięty piksel OBJ dla mozaiki poziomej.
    obj_latch: ObjPixel,
}

/// Stan chodzenia po teksturze afinicznej w obrębie linii.
#[derive(Clone, Copy, Default)]
struct Walker {
    x: i32,
    y: i32,
    /// Próbka z początku bloku mozaiki.
    hold_x: i32,
    hold_y: i32,
}

impl Default for Ppu {
    fn default() -> Self {
        Self::new()
    }
}

impl Ppu {
    pub fn new() -> Self {
        Self {
            framebuffer: vec![0; WIDTH * HEIGHT],
            vcount: 0,
            cycle: 0,
            hblank: false,
            ref_x: [0; 2],
            ref_y: [0; 2],
            ref_x_written: [false; 2],
            ref_y_written: [false; 2],
            x_done: 0,
            walk: [Walker::default(); 2],
            dispcnt_latch: [0; 3],
            layer_mask: 0xFFFF,
            skip_render: false,
            obj_latch: ObjPixel::default(),
        }
    }

    /// Cykl linii, w którym DISPCNT jest zatrzaskiwany.
    pub const LATCH_CYCLE: u32 = 40;

    /// Przesuwa rejestr zatrzasku DISPCNT i wpisuje bieżącą wartość.
    pub fn latch_dispcnt(&mut self, io: &[u8]) {
        self.dispcnt_latch = [
            self.dispcnt_latch[1],
            self.dispcnt_latch[2],
            io16(io, DISPCNT),
        ];
    }

    /// Początek nowej linii: nic jeszcze nie narysowano.
    pub fn begin_line(&mut self) {
        self.x_done = 0;
    }

    /// Ile pikseli bieżącej linii ma już ustalony wygląd w cyklu `cycle` (piksel `p` wychodzi
    /// z kompozytora w cyklu `PIXEL_DELAY + 4p`).
    pub fn pixels_ready(cycle: u32) -> usize {
        if cycle <= PIXEL_DELAY {
            0
        } else {
            ((cycle - PIXEL_DELAY) as usize).div_ceil(4).min(WIDTH)
        }
    }

    /// Zapis do BGxX (`y == false`) albo BGxY dla BG2 (`k = 0`) lub BG3 (`k = 1`).
    pub fn ref_written(&mut self, k: usize, y: bool) {
        if y {
            self.ref_y_written[k] = true
        } else {
            self.ref_x_written[k] = true
        }
    }

    /// Kopiuje punkty odniesienia z rejestrów (początek klatki i każdy zapis do BGxX/Y).
    pub fn latch_refs(&mut self, io: &[u8]) {
        for i in 0..2 {
            self.ref_x[i] = sext28(io32(io, 0x28 + i * 0x10));
            self.ref_y[i] = sext28(io32(io, 0x2C + i * 0x10));
        }
        self.ref_x_written = [false; 2];
        self.ref_y_written = [false; 2];
    }

    /// Koniec linii (zatrzask przed początkiem następnej – pomiary hw-test: ppu/bgx, ppu/bgpd): punkt odniesienia następnej linii to albo świeżo
    /// zapisana wartość rejestru, albo poprzedni punkt przesunięty o PB/PD.
    pub fn advance_refs(&mut self, io: &[u8]) {
        let dispcnt = io16(io, DISPCNT);
        let enabled = self.dispcnt_latch[0] & dispcnt;
        for i in 0..2 {
            // PB/PD dochodzą tylko, gdy tryb używa tego tła afinicznego i jest ono (zatrzaśnięcie
            // + bieżący DISPCNT) włączone – potwierdzone na sprzęcie przez autora NanoBoyAdvance.
            let uses_bg = match dispcnt & 7 {
                1 | 3..=5 => i == 0,
                2 => true,
                _ => false,
            };
            let step = uses_bg && enabled & (0x400 << i) != 0;
            self.ref_x[i] = if self.ref_x_written[i] {
                sext28(io32(io, 0x28 + i * 0x10))
            } else {
                self.ref_x[i].wrapping_add(if step {
                    io16(io, 0x22 + i * 0x10) as i16 as i32
                } else {
                    0
                })
            };
            self.ref_y[i] = if self.ref_y_written[i] {
                sext28(io32(io, 0x2C + i * 0x10))
            } else {
                self.ref_y[i].wrapping_add(if step {
                    io16(io, 0x26 + i * 0x10) as i16 as i32
                } else {
                    0
                })
            };
        }
        self.ref_x_written = [false; 2];
        self.ref_y_written = [false; 2];
    }

    /// Renderuje całą linię `self.vcount` od zera (używane głównie w testach).
    pub fn render_scanline(&mut self, io: &[u8], pal: &[u8], vram: &[u8], oam: &[u8]) {
        self.x_done = 0;
        self.render_span(WIDTH, io, pal, vram, oam);
    }

    /// Dorysowuje piksele bieżącej linii od `x_done` do `x_end` (bez tego pikseli) stanem
    /// rejestrów i pamięci z tej chwili. Wołane przed każdą zmianą stanu widoczną dla PPU
    /// w trakcie linii oraz na początku HBlanku (dokończenie linii).
    pub fn render_span(
        &mut self,
        mut x_end: usize,
        io: &[u8],
        pal: &[u8],
        vram: &[u8],
        oam: &[u8],
    ) {
        let y = self.vcount as usize;
        if y >= HEIGHT {
            return;
        }
        let green_swap = io[2] & 1 != 0;
        if green_swap {
            x_end &= !1; // zamiana zieleni działa na pary pikseli – kończymy tylko całe pary
        }
        let x0 = self.x_done;
        if x_end <= x0 {
            return;
        }
        let x1 = x_end;
        self.x_done = x1;
        if self.skip_render {
            return; // klatka przeznaczona do pominięcia (turbo): stan linii idzie dalej, pikseli nie liczymy
        }

        let dispcnt = io16(io, DISPCNT);

        // Wędrowanie po teksturze afinicznej odbywa się niezależnie od tego, czy BG jest włączone.
        let mut coords = [[(0i32, 0i32); WIDTH]; 2];
        for k in 0..2 {
            let (pa, pb, pc, pd) = affine_params(io, k);
            let mos = Mosaic::bg(io, io16(io, BG0CNT + (k + 2) * 2) & 0x40 != 0, y);
            let w = &mut self.walk[k];
            if x0 == 0 {
                let (sx, sy) = mos.adjust_ref(self.ref_x[k], self.ref_y[k], pb, pd);
                *w = Walker {
                    x: sx,
                    y: sy,
                    hold_x: sx,
                    hold_y: sy,
                };
            }
            for (x, c) in coords[k].iter_mut().enumerate().take(x1).skip(x0) {
                if mos.x(x) == x {
                    w.hold_x = w.x;
                    w.hold_y = w.y;
                }
                *c = (w.hold_x >> 8, w.hold_y >> 8);
                w.x = w.x.wrapping_add(pa);
                w.y = w.y.wrapping_add(pc);
            }
        }

        let forced_blank = (self.dispcnt_latch[0] | dispcnt) & 0x80 != 0;
        if forced_blank {
            self.framebuffer[y * WIDTH + x0..y * WIDTH + x1].fill(0x00FF_FFFF); // forced blank
            return;
        }
        let mode = dispcnt & 7;

        let mut layers = [[TRANSPARENT; WIDTH]; 4];
        let mut bg_on = [false; 4];
        for (b, on) in bg_on.iter_mut().enumerate() {
            *on = self.dispcnt_latch[0] & dispcnt & self.layer_mask & (0x100 << b) != 0;
        }
        match mode {
            0 => {
                for b in 0..4 {
                    if bg_on[b] {
                        render_text_bg(io, pal, vram, b, y, x0, x1, &mut layers[b]);
                    }
                }
            }
            1 => {
                for b in 0..2 {
                    if bg_on[b] {
                        render_text_bg(io, pal, vram, b, y, x0, x1, &mut layers[b]);
                    }
                }
                if bg_on[2] {
                    render_affine_bg(io, pal, vram, 2, x0, x1, &coords[0], &mut layers[2]);
                }
                bg_on[3] = false;
            }
            2 => {
                for b in 2..4 {
                    if bg_on[b] {
                        render_affine_bg(io, pal, vram, b, x0, x1, &coords[b - 2], &mut layers[b]);
                    }
                }
                bg_on[0] = false;
                bg_on[1] = false;
            }
            3..=5 => {
                if bg_on[2] {
                    render_bitmap_bg(pal, vram, mode, dispcnt, x0, x1, &coords[0], &mut layers[2]);
                }
                bg_on[0] = false;
                bg_on[1] = false;
                bg_on[3] = false;
            }
            _ => bg_on = [false; 4],
        }

        let obj_enabled = self.dispcnt_latch[0] & dispcnt & self.layer_mask & 0x1000 != 0;
        let obj = render_sprites(io, vram, oam, y, x0, x1, dispcnt, obj_enabled);

        self.compose(
            io,
            pal,
            y,
            x0,
            x1,
            dispcnt,
            &layers,
            &bg_on,
            &obj,
            obj_enabled,
        );

        // Nieudokumentowany rejestr 0x04000002 bit 0 („green swap"): sąsiednie piksele
        // zamieniają się składową zieloną (nba hw-test: ppu/greenswap).
        if green_swap {
            let (pairs, _) = self.framebuffer[y * WIDTH + x0..y * WIDTH + x1].as_chunks_mut::<2>();
            for [a, b] in pairs {
                let (ga, gb) = (*a & 0xFF00, *b & 0xFF00);
                *a = *a & !0xFF00 | gb;
                *b = *b & !0xFF00 | ga;
            }
        }
    }

    // ---- kompozycja ---------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn compose(
        &mut self,
        io: &[u8],
        pal: &[u8],
        y: usize,
        x0: usize,
        x1: usize,
        dispcnt: u16,
        layers: &[[u16; WIDTH]; 4],
        bg_on: &[bool; 4],
        obj: &ObjLine,
        obj_enabled: bool,
    ) {
        let backdrop = pal16(pal, 0);
        let bg_prio: [u8; 4] = std::array::from_fn(|b| (io16(io, BG0CNT + b * 2) & 3) as u8);

        let win_enabled = dispcnt & 0xE000 != 0;
        let winin = io16(io, WININ);
        let winout = io16(io, WINOUT);
        let in_range = |v: usize, lo: u8, hi: u8, max: usize| {
            let (lo, hi) = (lo as usize, (hi as usize).min(max));
            if lo <= hi {
                v >= lo && v < hi
            } else {
                v >= lo || v < hi
            }
        };
        let in_window = |n: usize, x: usize| {
            let h = WIN0H + n * 2;
            let v = h + 4;
            in_range(x, io[h + 1], io[h], WIDTH) && in_range(y, io[v + 1], io[v], HEIGHT)
        };

        let bldcnt = io16(io, BLDCNT);
        let effect = (bldcnt >> 6) & 3;
        let first_target = bldcnt & 0x3F;
        let second_target = (bldcnt >> 8) & 0x3F;
        let alpha = io16(io, BLDALPHA);
        let eva = ((alpha & 0x1F) as u32).min(16);
        let evb = (((alpha >> 8) & 0x1F) as u32).min(16);
        let evy = ((io16(io, BLDY) & 0x1F) as u32).min(16);

        let obj_mh = (((io16(io, MOSAIC) >> 8) & 0xF) + 1) as usize;
        let mut latch = self.obj_latch;
        let row = &mut self.framebuffer[y * WIDTH..(y + 1) * WIDTH];
        for (x, out) in row.iter_mut().enumerate().take(x1).skip(x0) {
            // Mozaika pozioma OBJ działa na gotowej linii sprite'ów: pierwszy piksel bloku jest
            // trzymany, chyba że pojawi się piksel bez mozaiki albo mozaikowy o wyższym priorytecie.
            let cur = if obj_enabled {
                ObjPixel {
                    idx: obj.idx[x],
                    prio: obj.prio[x],
                    mosaic: obj.mosaic[x],
                    semi: obj.semi[x],
                }
            } else {
                ObjPixel::default()
            };
            if !cur.mosaic || !latch.mosaic || cur.prio < latch.prio || x % obj_mh == 0 {
                latch = cur;
            }

            let flags: u16 = if !win_enabled {
                0x3F
            } else if dispcnt & 0x2000 != 0 && in_window(0, x) {
                winin & 0x3F
            } else if dispcnt & 0x4000 != 0 && in_window(1, x) {
                (winin >> 8) & 0x3F
            } else if dispcnt & 0x8000 != 0 && obj_enabled && obj.window[x] {
                (winout >> 8) & 0x3F
            } else {
                winout & 0x3F
            };

            // Dwie najwyższe nieprzezroczyste warstwy: (kolor, id warstwy 0-3 BG, 4 OBJ, 5 backdrop).
            let mut found: [(u16, u16); 2] = [(backdrop, 5); 2];
            let mut n = 0;
            'search: for prio in 0..4u8 {
                if flags & 0x10 != 0 && latch.idx != 0 && latch.prio == prio {
                    found[n] = (pal16(pal, latch.idx as usize), 4);
                    n += 1;
                    if n == 2 {
                        break 'search;
                    }
                }
                for b in 0..4 {
                    if bg_on[b]
                        && flags & (1 << b) != 0
                        && bg_prio[b] == prio
                        && layers[b][x] != TRANSPARENT
                    {
                        found[n] = (layers[b][x], b as u16);
                        n += 1;
                        if n == 2 {
                            break 'search;
                        }
                    }
                }
            }
            let (top, top_id) = found[0];
            let (below, below_id) = found[1];

            let top_is_semi = top_id == 4 && latch.semi;
            let color = if flags & 0x20 == 0 {
                top
            } else if top_is_semi && second_target & (1 << below_id) != 0 {
                blend(top, below, eva, evb)
            } else {
                match effect {
                    1 if first_target & (1 << top_id) != 0
                        && second_target & (1 << below_id) != 0 =>
                    {
                        blend(top, below, eva, evb)
                    }
                    2 if first_target & (1 << top_id) != 0 => fade(top, evy, true),
                    3 if first_target & (1 << top_id) != 0 => fade(top, evy, false),
                    _ => top,
                }
            };
            *out = to_rgb(color);
        }
        self.obj_latch = latch;
    }
}

// ---- tła afiniczne i bitmapowe --------------------------------------------------

/// Tło afiniczne (tryby 1 i 2). `coords` to współrzędne w teksturze (całkowite) dla kolejnych pikseli.
#[allow(clippy::too_many_arguments)]
fn render_affine_bg(
    io: &[u8],
    pal: &[u8],
    vram: &[u8],
    bg: usize,
    x0: usize,
    x1: usize,
    coords: &[(i32, i32); WIDTH],
    out: &mut [u16; WIDTH],
) {
    let cnt = io16(io, BG0CNT + bg * 2) as usize;
    let char_base = ((cnt >> 2) & 3) * 0x4000;
    let screen_base = ((cnt >> 8) & 0x1F) * 0x800;
    let size = 128usize << (cnt >> 14);
    let wrap = cnt & 0x2000 != 0;

    for x in x0..x1 {
        let (mut tx, mut ty) = coords[x];
        if wrap {
            tx &= size as i32 - 1;
            ty &= size as i32 - 1;
        } else if tx < 0 || ty < 0 || tx >= size as i32 || ty >= size as i32 {
            continue;
        }
        let (tx, ty) = (tx as usize, ty as usize);
        let tile = vram8(vram, screen_base + (ty / 8) * (size / 8) + tx / 8) as usize;
        let idx = vram8(vram, char_base + tile * 64 + (ty & 7) * 8 + (tx & 7)) as usize;
        if idx != 0 {
            out[x] = pal16(pal, idx);
        }
    }
}

/// Tryby 3, 4, 5: BG2 jako bitmapa (z transformacją afiniczną).
#[allow(clippy::too_many_arguments)]
fn render_bitmap_bg(
    pal: &[u8],
    vram: &[u8],
    mode: u16,
    dispcnt: u16,
    x0: usize,
    x1: usize,
    coords: &[(i32, i32); WIDTH],
    out: &mut [u16; WIDTH],
) {
    let frame = if dispcnt & 0x10 != 0 { 0xA000 } else { 0 };
    let (w, h) = if mode == 5 { (160, 128) } else { (240, 160) };
    for x in x0..x1 {
        let (tx, ty) = coords[x];
        if tx < 0 || ty < 0 || tx >= w || ty >= h {
            continue;
        }
        let (tx, ty) = (tx as usize, ty as usize);
        match mode {
            3 => out[x] = vram16(vram, (ty * 240 + tx) * 2) & 0x7FFF,
            4 => {
                let idx = vram8(vram, frame + ty * 240 + tx) as usize;
                if idx != 0 {
                    out[x] = pal16(pal, idx);
                }
            }
            _ => out[x] = vram16(vram, frame + (ty * 160 + tx) * 2) & 0x7FFF,
        }
    }
}

fn blend(a: u16, b: u16, eva: u32, evb: u32) -> u16 {
    let ch = |shift: u32| {
        let ca = ((a >> shift) & 31) as u32;
        let cb = ((b >> shift) & 31) as u32;
        ((ca * eva + cb * evb) / 16).min(31) as u16
    };
    ch(0) | (ch(5) << 5) | (ch(10) << 10)
}

fn fade(c: u16, evy: u32, brighten: bool) -> u16 {
    let ch = |shift: u32| {
        let v = ((c >> shift) & 31) as u32;
        let r = if brighten {
            v + (31 - v) * evy / 16
        } else {
            v - v * evy / 16
        };
        r as u16
    };
    ch(0) | (ch(5) << 5) | (ch(10) << 10)
}

/// Macierz afiniczna BG2 (k = 0) lub BG3 (k = 1): (PA, PB, PC, PD) jako liczby 8.8 ze znakiem.
fn affine_params(io: &[u8], k: usize) -> (i32, i32, i32, i32) {
    let g = |o: usize| io16(io, BG2PA + k * 0x10 + o) as i16 as i32;
    (g(0), g(2), g(4), g(6))
}

/// Mozaika (rejestr MOSAIC): zaokrągla współrzędne ekranu w dół do początku bloku.
#[derive(Clone, Copy)]
struct Mosaic {
    h: usize,
    /// Linia względem początku bloku pionowego (o ile linii cofamy punkt odniesienia).
    line_in_block: usize,
}

impl Mosaic {
    /// Mozaika teł. `enabled` pochodzi z bitu 6 BGxCNT; bez niej rozmiar bloku to 1×1.
    fn bg(io: &[u8], enabled: bool, y: usize) -> Self {
        let m = io16(io, MOSAIC) as usize;
        let (h, v) = if enabled {
            ((m & 0xF) + 1, ((m >> 4) & 0xF) + 1)
        } else {
            (1, 1)
        };
        Self {
            h,
            line_in_block: y % v,
        }
    }

    #[inline]
    fn x(&self, x: usize) -> usize {
        x - x % self.h
    }

    /// Punkt odniesienia pierwszej linii bloku: cofamy o `line_in_block` kroków PB/PD.
    fn adjust_ref(&self, x: i32, y: i32, pb: i32, pd: i32) -> (i32, i32) {
        let n = self.line_in_block as i32;
        (
            x.wrapping_sub(pb.wrapping_mul(n)),
            y.wrapping_sub(pd.wrapping_mul(n)),
        )
    }
}

// ---- tła tekstowe -----------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn render_text_bg(
    io: &[u8],
    pal: &[u8],
    vram: &[u8],
    bg: usize,
    y: usize,
    x0: usize,
    x1: usize,
    out: &mut [u16; WIDTH],
) {
    let cnt = io16(io, BG0CNT + bg * 2) as usize;
    let hofs = (io16(io, BG0HOFS + bg * 4) & 0x1FF) as usize;
    let vofs = (io16(io, BG0HOFS + bg * 4 + 2) & 0x1FF) as usize;
    let char_base = ((cnt >> 2) & 3) * 0x4000;
    let screen_base = ((cnt >> 8) & 0x1F) * 0x800;
    let color256 = cnt & 0x80 != 0;
    let size = cnt >> 14;
    let (w, h) = match size {
        0 => (256, 256),
        1 => (512, 256),
        2 => (256, 512),
        _ => (512, 512),
    };
    let mosaic = cnt & 0x40 != 0;
    let mreg = io16(io, MOSAIC) as usize;
    let (mh, mv) = ((mreg & 0xF) + 1, ((mreg >> 4) & 0xF) + 1);

    let yy = if mosaic { y - y % mv } else { y };
    let py = (yy + vofs) & (h - 1);
    for (x, px_out) in out.iter_mut().enumerate().take(x1).skip(x0) {
        let xx = if mosaic { x - x % mh } else { x };
        let px = (xx + hofs) & (w - 1);
        let block = match size {
            0 => 0,
            1 => px / 256,
            2 => py / 256,
            _ => px / 256 + (py / 256) * 2,
        };
        let entry_addr = screen_base + block * 0x800 + (((py / 8) % 32) * 32 + (px / 8) % 32) * 2;
        let entry = vram16(vram, entry_addr) as usize;
        let tile = entry & 0x3FF;
        let ix = if entry & 0x400 != 0 {
            7 - (px & 7)
        } else {
            px & 7
        };
        let iy = if entry & 0x800 != 0 {
            7 - (py & 7)
        } else {
            py & 7
        };
        let idx = if color256 {
            vram8(vram, char_base + tile * 64 + iy * 8 + ix) as usize
        } else {
            let b = vram8(vram, char_base + tile * 32 + iy * 4 + ix / 2);
            (if ix & 1 != 0 { b >> 4 } else { b & 0xF }) as usize
        };
        if idx != 0 {
            let pal_index = if color256 {
                idx
            } else {
                (entry >> 12) * 16 + idx
            };
            *px_out = pal16(pal, pal_index);
        }
    }
}

// ---- sprity -------------------------------------------------------------------------

/// Rozmiary sprite'ów [kształt][rozmiar] jako (szerokość, wysokość).
const OBJ_SIZES: [[(i32, i32); 4]; 3] = [
    [(8, 8), (16, 16), (32, 32), (64, 64)],
    [(16, 8), (32, 8), (32, 16), (64, 32)],
    [(8, 16), (8, 32), (16, 32), (32, 64)],
];

#[allow(clippy::too_many_arguments)]
fn render_sprites(
    io: &[u8],
    vram: &[u8],
    oam: &[u8],
    y: usize,
    x0: usize,
    x1: usize,
    dispcnt: u16,
    enabled: bool,
) -> ObjLine {
    let mut line = ObjLine {
        idx: [0; WIDTH],
        prio: [0; WIDTH],
        mosaic: [false; WIDTH],
        semi: [false; WIDTH],
        window: [false; WIDTH],
    };
    if !enabled {
        return line;
    }
    let one_d = dispcnt & 0x40 != 0;
    let bitmap_mode = (dispcnt & 7) >= 3;
    let mreg = io16(io, MOSAIC) as usize;
    let obj_mv = ((mreg >> 12) & 0xF) + 1;
    let oam16 = |off: usize| u16::from_le_bytes([oam[off], oam[off + 1]]);

    for i in 0..128usize {
        let a0 = oam16(i * 8);
        let a1 = oam16(i * 8 + 2);
        let a2 = oam16(i * 8 + 4);
        let affine = a0 & 0x100 != 0;
        let double = affine && a0 & 0x200 != 0;
        if !affine && a0 & 0x200 != 0 {
            continue; // sprite wyłączony
        }
        let obj_mode = (a0 >> 10) & 3;
        if obj_mode == 3 {
            continue;
        }
        let shape = (a0 >> 14) as usize;
        if shape == 3 {
            continue;
        }
        let (w, h) = OBJ_SIZES[shape][(a1 >> 14) as usize];
        let (bw, bh) = if double { (w * 2, h * 2) } else { (w, h) };

        // Mozaika sprite'a: linia próbkowana jest z początku bloku pionowego.
        let mosaic = a0 & 0x1000 != 0;
        let rel_y = (y as i32 - (a0 & 0xFF) as i32) & 0xFF;
        if rel_y >= bh {
            continue;
        }
        // Mozaika pionowa cofa linię o położenie w bloku, ale nie wyżej niż do górnej krawędzi sprite'a.
        let dy = if mosaic {
            (rel_y - (y % obj_mv) as i32).max(0)
        } else {
            rel_y
        };
        let mut sx = (a1 & 0x1FF) as i32;
        if sx >= 256 {
            sx -= 512;
        }

        let color256 = a0 & 0x2000 != 0;
        let tile_base = (a2 & 0x3FF) as usize;
        let prio = ((a2 >> 10) & 3) as u8;
        let palbank = (a2 >> 12) as usize;
        let params = if affine {
            let base = ((a1 >> 9) & 0x1F) as usize * 32;
            Some([6, 14, 22, 30].map(|o| oam16(base + o) as i16 as i32))
        } else {
            None
        };

        for dx in 0..bw {
            let screen_x = sx + dx;
            if !(x0 as i32..x1 as i32).contains(&screen_x) {
                continue;
            }
            let (ox, oy) = match params {
                Some([pa, pb, pc, pd]) => {
                    let (cx, cy) = (bw / 2, bh / 2);
                    let ox = ((pa * (dx - cx) + pb * (dy - cy)) >> 8) + w / 2;
                    let oy = ((pc * (dx - cx) + pd * (dy - cy)) >> 8) + h / 2;
                    if ox < 0 || ox >= w || oy < 0 || oy >= h {
                        continue;
                    }
                    (ox, oy)
                }
                None => (
                    if a1 & 0x1000 != 0 { w - 1 - dx } else { dx },
                    if a1 & 0x2000 != 0 { h - 1 - dy } else { dy },
                ),
            };
            let (ox, oy) = (ox as usize, oy as usize);
            let width_tiles = (w / 8) as usize;
            let idx = if color256 {
                let row_stride = if one_d { width_tiles * 2 } else { 32 };
                let tile = (tile_base + (oy / 8) * row_stride + (ox / 8) * 2) & 0x3FF;
                if bitmap_mode && tile < 512 {
                    continue;
                }
                vram[0x10000 + ((tile * 32 + (oy & 7) * 8 + (ox & 7)) & 0x7FFF)] as usize
            } else {
                let row_stride = if one_d { width_tiles } else { 32 };
                let tile = (tile_base + (oy / 8) * row_stride + ox / 8) & 0x3FF;
                if bitmap_mode && tile < 512 {
                    continue;
                }
                let b = vram[0x10000 + ((tile * 32 + (oy & 7) * 4 + (ox & 7) / 2) & 0x7FFF)];
                (if ox & 1 != 0 { b >> 4 } else { b & 0xF }) as usize
            };
            let x = screen_x as usize;
            let opaque = idx != 0;
            if obj_mode == 2 && opaque {
                line.window[x] = true; // piksel okna OBJ: nie zmienia koloru ani priorytetu
                continue;
            }
            // Przezroczysty piksel też aktualizuje priorytet i flagę mozaiki (jak na sprzęcie),
            // o ile wygrywa priorytetem albo miejsce jest puste.
            if prio < line.prio[x] || line.idx[x] == 0 {
                if opaque {
                    line.idx[x] = (256 + if color256 { idx } else { palbank * 16 + idx }) as u16;
                    line.semi[x] = obj_mode == 1;
                }
                line.mosaic[x] = mosaic && obj_mode != 2;
                line.prio[x] = prio;
            }
        }
    }
    line
}

impl Snapshot for Ppu {
    /// Bufor klatki nie jest częścią stanu – każda linia jest renderowana od nowa.
    fn save(&self, w: &mut StateWriter) {
        w.u16(self.vcount);
        w.u32(self.cycle);
        w.bool(self.hblank);
        self.dispcnt_latch.iter().for_each(|&v| w.u16(v));
        self.ref_x.iter().chain(&self.ref_y).for_each(|&v| w.i32(v));
        self.ref_x_written
            .iter()
            .chain(&self.ref_y_written)
            .for_each(|&b| w.bool(b));
    }

    fn load(&mut self, r: &mut StateReader) {
        self.vcount = r.u16() % LINES_TOTAL;
        self.cycle = r.u32().min(CYCLES_LINE - 1);
        self.hblank = r.bool();
        self.dispcnt_latch.iter_mut().for_each(|v| *v = r.u16());
        self.ref_x
            .iter_mut()
            .chain(&mut self.ref_y)
            .for_each(|v| *v = r.i32());
        self.ref_x_written
            .iter_mut()
            .chain(&mut self.ref_y_written)
            .for_each(|b| *b = r.bool());
        self.x_done = 0; // linię w toku rysujemy od nowa (bufor klatki nie jest częścią stanu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mem {
        io: Vec<u8>,
        pal: Vec<u8>,
        vram: Vec<u8>,
        oam: Vec<u8>,
    }

    impl Mem {
        fn new() -> Self {
            Self {
                io: vec![0; 0x400],
                pal: vec![0; 0x400],
                vram: vec![0; 0x18000],
                oam: vec![0; 0x400],
            }
        }
        fn set_io16(&mut self, off: usize, v: u16) {
            self.io[off..off + 2].copy_from_slice(&v.to_le_bytes());
        }
        fn set_pal(&mut self, i: usize, v: u16) {
            self.pal[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
        fn render(&self, ppu: &mut Ppu, y: u16) {
            ppu.vcount = y;
            // Zatrzask DISPCNT „dogonił" bieżącą wartość (tak jak po kilku liniach od zapisu).
            for _ in 0..3 {
                ppu.latch_dispcnt(&self.io);
            }
            ppu.render_scanline(&self.io, &self.pal, &self.vram, &self.oam);
        }
    }

    #[test]
    fn bg_enable_is_delayed_but_disable_is_immediate() {
        let mut t = Mem::new();
        t.set_io16(0, 0x0100); // tryb 0, BG0 włączone
        t.set_io16(8, 1 << 8); // BG0CNT: mapa kafelków pod 0x800, kafelki pod 0
        t.vram[0..32].fill(0x11); // kafelek 0: wszystkie piksele mają kolor 1
        t.set_pal(0, 0x001F); // backdrop: czerwony
        t.set_pal(1, 0x03E0); // kolor 1: zielony
        let mut ppu = Ppu::new();
        ppu.vcount = 5;
        // zatrzask jeszcze „pamięta" wyłączone BG0: tło nie jest rysowane
        ppu.render_scanline(&t.io, &t.pal, &t.vram, &t.oam);
        assert_eq!(ppu.framebuffer[5 * WIDTH], to_rgb(0x001F));
        // po trzech zatrzaśnięciach BG0 jest już uwzględnione
        for _ in 0..3 {
            ppu.latch_dispcnt(&t.io);
        }
        ppu.render_scanline(&t.io, &t.pal, &t.vram, &t.oam);
        assert_eq!(ppu.framebuffer[5 * WIDTH], to_rgb(0x03E0));
        // a jego wyłączenie działa od razu (zatrzask jest łączony AND-em z bieżącym DISPCNT)
        t.set_io16(0, 0);
        ppu.render_scanline(&t.io, &t.pal, &t.vram, &t.oam);
        assert_eq!(ppu.framebuffer[5 * WIDTH], to_rgb(0x001F));
    }

    #[test]
    fn forced_blank_is_released_only_after_latch_catches_up() {
        let mut t = Mem::new();
        t.set_io16(0, 0x0080);
        let mut ppu = Ppu::new();
        ppu.vcount = 3;
        for _ in 0..3 {
            ppu.latch_dispcnt(&t.io);
        }
        t.set_io16(0, 0); // zdjęcie forced blank: zatrzask nadal ma bit
        ppu.render_scanline(&t.io, &t.pal, &t.vram, &t.oam);
        assert_eq!(ppu.framebuffer[3 * WIDTH], 0x00FF_FFFF);
        for _ in 0..3 {
            ppu.latch_dispcnt(&t.io);
        }
        ppu.render_scanline(&t.io, &t.pal, &t.vram, &t.oam);
        assert_ne!(ppu.framebuffer[3 * WIDTH], 0x00FF_FFFF);
    }

    #[test]
    fn partial_render_continues_where_it_stopped() {
        let mut t = Mem::new();
        t.set_io16(0, 0x0403); // mode 3, BG2
        for x in 0..WIDTH {
            t.vram[x * 2..x * 2 + 2].copy_from_slice(&0x03E0u16.to_le_bytes());
        }
        t.set_io16(0x20, 0x100); // PA = 1
        t.set_io16(0x26, 0x100); // PD = 1
        let mut ppu = Ppu::new();
        ppu.vcount = 0;
        for _ in 0..3 {
            ppu.latch_dispcnt(&t.io);
        }
        ppu.render_span(100, &t.io, &t.pal, &t.vram, &t.oam);
        // w połowie linii zmieniamy VRAM: reszta linii ma nowy kolor, początek – stary
        for x in 0..WIDTH {
            t.vram[x * 2..x * 2 + 2].copy_from_slice(&0x7C00u16.to_le_bytes());
        }
        ppu.render_span(WIDTH, &t.io, &t.pal, &t.vram, &t.oam);
        assert_eq!(ppu.framebuffer[99], to_rgb(0x03E0));
        assert_eq!(ppu.framebuffer[100], to_rgb(0x7C00));
    }

    #[test]
    fn reference_point_write_applies_from_next_line_and_pb_accumulates() {
        let mut t = Mem::new();
        t.set_io16(0, 0x0403); // mode 3, BG2
        t.set_io16(0x22, 0x100); // PB = 1
        let mut ppu = Ppu::new();
        for _ in 0..3 {
            ppu.latch_dispcnt(&t.io);
        }
        ppu.latch_refs(&t.io);
        ppu.advance_refs(&t.io);
        assert_eq!(ppu.ref_x[0], 0x100); // PB dodane po linii
        t.io[0x28..0x2C].copy_from_slice(&0x0000_0500u32.to_le_bytes());
        ppu.ref_written(0, false);
        ppu.advance_refs(&t.io);
        assert_eq!(ppu.ref_x[0], 0x500); // zapis zastępuje punkt (bez dodawania PB)
        ppu.advance_refs(&t.io);
        assert_eq!(ppu.ref_x[0], 0x600);
    }

    #[test]
    fn obj_horizontal_mosaic_holds_first_pixel_of_screen_aligned_block() {
        let mut t = Mem::new();
        t.set_io16(0x4C, 0x0200); // OBJ mosaic H = 3
        t.set_pal(256 + 1, 0x001F);
        t.set_pal(256 + 2, 0x03E0);
        // kafelek: kolumny na zmianę kolor 1 i 2
        for row in 0..8 {
            let o = 0x10000 + row * 4;
            t.vram[o..o + 4].copy_from_slice(&0x2121_2121u32.to_le_bytes());
        }
        t.oam[0..2].copy_from_slice(&0x1000u16.to_le_bytes()); // Y=0, mozaika
        t.oam[2..4].copy_from_slice(&8u16.to_le_bytes()); // X=8
        let mut ppu = Ppu::new();
        ppu.vcount = 0;
        t.set_io16(0, 0x1000); // tryb 0, OBJ włączone
        t.render(&mut ppu, 0);
        let px = |x: usize| ppu.framebuffer[x];
        // bloki po 3 piksele wyrównane do ekranu: 9,10,11 mają kolor pierwszego piksela bloku (x=9)
        assert_eq!(px(9), px(10));
        assert_eq!(px(10), px(11));
        assert_ne!(px(9), px(12)); // następny blok zaczyna się od innej kolumny kafelka
    }

    #[test]
    fn green_swap_exchanges_green_of_neighbouring_pixels() {
        let mut ppu = Ppu::new();
        let mut io = vec![0u8; 0x400];
        let mut pal = vec![0u8; 0x400];
        let mut vram = vec![0u8; 0x1_8000];
        let oam = vec![0u8; 0x400];
        io[0..2].copy_from_slice(&0x0403u16.to_le_bytes()); // tryb 3, BG2
        for reg in [0x20, 0x26] {
            io[reg..reg + 2].copy_from_slice(&0x100u16.to_le_bytes()); // macierz jednostkowa
        }
        for x in 0..WIDTH {
            let c: u16 = if x % 2 == 0 { 0x001F } else { 0x03E0 }; // czerwony, zielony
            vram[x * 2..x * 2 + 2].copy_from_slice(&c.to_le_bytes());
        }
        pal[0] = 0;
        for _ in 0..3 {
            ppu.latch_dispcnt(&io);
        }
        ppu.render_scanline(&io, &pal, &vram, &oam);
        let plain = (ppu.framebuffer[0], ppu.framebuffer[1]);
        io[2] = 1;
        ppu.render_scanline(&io, &pal, &vram, &oam);
        assert_eq!(ppu.framebuffer[0] & 0xFF00, plain.1 & 0xFF00);
        assert_eq!(ppu.framebuffer[1] & 0xFF00, plain.0 & 0xFF00);
        assert_ne!(plain.0 & 0xFF00, plain.1 & 0xFF00);
    }

    #[test]
    fn rgb_expansion() {
        assert_eq!(to_rgb(0x7FFF), 0x00FF_FFFF);
        assert_eq!(to_rgb(0x001F), 0x00FF_0000);
        assert_eq!(to_rgb(0x03E0), 0x0000_FF00);
        assert_eq!(to_rgb(0x7C00), 0x0000_00FF);
    }

    #[test]
    fn forced_blank_is_white() {
        let mut m = Mem::new();
        m.set_io16(DISPCNT, 0x0080);
        let mut ppu = Ppu::new();
        m.render(&mut ppu, 3);
        assert_eq!(ppu.framebuffer[3 * WIDTH], 0x00FF_FFFF);
    }

    #[test]
    fn mode3_draws_direct_color_through_identity_matrix() {
        let mut m = Mem::new();
        m.set_io16(DISPCNT, 3 | 0x400);
        m.set_io16(BG2PA, 0x100);
        m.set_io16(BG2PA + 6, 0x100);
        let off = 7 * 2;
        m.vram[off..off + 2].copy_from_slice(&0x001Fu16.to_le_bytes());
        let mut ppu = Ppu::new();
        ppu.latch_refs(&m.io);
        m.render(&mut ppu, 0);
        assert_eq!(ppu.framebuffer[7], 0x00FF_0000);
        assert_eq!(ppu.framebuffer[8], 0); // backdrop = paleta[0] = 0
    }

    #[test]
    fn mode4_uses_palette_and_index_zero_is_transparent() {
        let mut m = Mem::new();
        m.set_io16(DISPCNT, 4 | 0x400);
        m.set_io16(BG2PA, 0x100);
        m.set_io16(BG2PA + 6, 0x100);
        m.set_pal(0, 0x7C00); // backdrop niebieski
        m.set_pal(9, 0x03E0); // zielony
        m.vram[2] = 9;
        let mut ppu = Ppu::new();
        ppu.latch_refs(&m.io);
        m.render(&mut ppu, 0);
        assert_eq!(ppu.framebuffer[0], 0x0000_00FF);
        assert_eq!(ppu.framebuffer[1], 0x0000_00FF);
        assert_eq!(ppu.framebuffer[2], 0x0000_FF00);
    }

    #[test]
    fn text_bg_4bpp_tile_with_hflip() {
        let mut m = Mem::new();
        m.set_io16(DISPCNT, 0x100); // mode 0, BG0
        m.set_io16(BG0CNT, 1 << 8); // screen base 1 (0x800), char base 0
        m.set_pal(1, 0x001F);
        m.set_pal(2, 0x03E0);
        // kafel 1: pierwszy wiersz = piksele 0..7 -> idx 1,2,0,0,...
        m.vram[32] = 0x21; // px0 = 1, px1 = 2
        // wpis mapy (0,0): kafel 1, hflip
        m.vram[0x800..0x802].copy_from_slice(&(1u16 | 0x400).to_le_bytes());
        let mut ppu = Ppu::new();
        m.render(&mut ppu, 0);
        // po odbiciu: px7 = 1 (czerwony), px6 = 2 (zielony)
        assert_eq!(ppu.framebuffer[7], 0x00FF_0000);
        assert_eq!(ppu.framebuffer[6], 0x0000_FF00);
        assert_eq!(ppu.framebuffer[0], 0);
    }

    #[test]
    fn sprite_is_drawn_and_priority_beats_background() {
        let mut m = Mem::new();
        m.set_io16(DISPCNT, 0x1000 | 0x40); // OBJ on, 1D
        m.set_pal(256 + 1, 0x001F);
        // kafel 0 sprite'a (VRAM 0x10000): cały wiersz 0 = indeks 1
        for b in 0..4 {
            m.vram[0x10000 + b] = 0x11;
        }
        // sprite 0: y=0, x=10, rozmiar 8x8, 4bpp, kafel 0, priorytet 0
        m.oam[0..2].copy_from_slice(&0u16.to_le_bytes());
        m.oam[2..4].copy_from_slice(&10u16.to_le_bytes());
        m.oam[4..6].copy_from_slice(&0u16.to_le_bytes());
        // pozostałe sprity wyłącz
        for i in 1..128 {
            m.oam[i * 8..i * 8 + 2].copy_from_slice(&0x200u16.to_le_bytes());
        }
        let mut ppu = Ppu::new();
        m.render(&mut ppu, 0);
        assert_eq!(ppu.framebuffer[10], 0x00FF_0000);
        assert_eq!(ppu.framebuffer[17], 0x00FF_0000);
        assert_eq!(ppu.framebuffer[18], 0);
        m.render(&mut ppu, 1); // druga linia kafla jest pusta
        assert_eq!(ppu.framebuffer[WIDTH + 10], 0);
    }

    #[test]
    fn mosaic_repeats_pixels_in_blocks_on_bitmap_bg() {
        let mut m = Mem::new();
        m.set_io16(DISPCNT, 3 | 0x400);
        m.set_io16(BG0CNT + 4, 0x40); // BG2: mozaika
        m.set_io16(MOSAIC, 0x0003); // bloki 4 px poziomo, 1 px pionowo
        m.set_io16(BG2PA, 0x100);
        m.set_io16(BG2PA + 6, 0x100);
        for x in 0..8usize {
            m.vram[x * 2..x * 2 + 2].copy_from_slice(&(x as u16 + 1).to_le_bytes());
        }
        let mut ppu = Ppu::new();
        ppu.latch_refs(&m.io);
        m.render(&mut ppu, 0);
        // piksele 0..3 biorą kolor piksela 0, piksele 4..7 – piksela 4
        assert_eq!(ppu.framebuffer[0], ppu.framebuffer[3]);
        assert_eq!(ppu.framebuffer[4], ppu.framebuffer[7]);
        assert_ne!(ppu.framebuffer[0], ppu.framebuffer[4]);
    }

    #[test]
    fn brightness_effects() {
        assert_eq!(fade(0x0000, 16, true), 0x7FFF);
        assert_eq!(fade(0x7FFF, 16, false), 0x0000);
        assert_eq!(blend(0x001F, 0x7C00, 8, 8), 0x3C0F); // R=15, B=15
    }

    #[test]
    fn window_range_wraps_when_left_greater_than_right() {
        let mut m = Mem::new();
        // WIN0 aktywne, wnętrze: x 200..40 (zawija), cała wysokość; BG2 tryb 3 widoczne tylko w oknie
        m.set_io16(DISPCNT, 3 | 0x400 | 0x2000);
        m.set_io16(BG2PA, 0x100);
        m.set_io16(BG2PA + 6, 0x100);
        m.set_io16(WIN0H, (200 << 8) | 40);
        m.set_io16(WIN0H + 4, 160);
        m.set_io16(WININ, 0x3F);
        m.set_io16(WINOUT, 0);
        for x in 0..240 {
            m.vram[x * 2..x * 2 + 2].copy_from_slice(&0x001Fu16.to_le_bytes());
        }
        let mut ppu = Ppu::new();
        ppu.latch_refs(&m.io);
        m.render(&mut ppu, 0);
        assert_eq!(ppu.framebuffer[10], 0x00FF_0000); // w oknie
        assert_eq!(ppu.framebuffer[100], 0); // poza oknem
        assert_eq!(ppu.framebuffer[220], 0x00FF_0000);
    }
}
