//! Obróbka obrazu po stronie frontendu: korekcja barw LCD i mieszanie klatek.
//!
//! Rdzeń emulatora oddaje „surowe” kolory (15 bit → 24 bit). Prawdziwy wyświetlacz GBA
//! był ciemny, o mocno nieliniowej charakterystyce i wyraźnie mieszał kanały – gry były
//! kolorowane właśnie pod niego, więc bez korekcji wyglądają krzykliwie i zbyt jasno.

const LCD_GAMMA: f32 = 4.0;
const OUT_GAMMA: f32 = 2.2;

/// Tablica korekcji dla wszystkich 32768 kolorów 15-bitowych.
pub struct ColorCorrection {
    lut: Vec<u32>,
}

impl ColorCorrection {
    pub fn new() -> Self {
        // Gamma panelu LCD dla każdej z 32 wartości kanału.
        let lcd: Vec<f32> = (0..32).map(|v| (v as f32 / 31.0).powf(LCD_GAMMA)).collect();
        let mut lut = Vec::with_capacity(32768);
        for index in 0..32768usize {
            let (r, g, b) = (
                lcd[index & 31],
                lcd[(index >> 5) & 31],
                lcd[(index >> 10) & 31],
            );
            // Przesłuch między kanałami (macierz o wierszach sumujących się do 1, więc biel zostaje biała).
            let mixed = [
                (r * 26.0 + g * 4.0 + b * 2.0) / 32.0,
                (g * 24.0 + b * 8.0) / 32.0,
                (r * 6.0 + g * 4.0 + b * 22.0) / 32.0,
            ];
            let [r8, g8, b8] =
                mixed.map(|c| (c.clamp(0.0, 1.0).powf(1.0 / OUT_GAMMA) * 255.0 + 0.5) as u32);
            lut.push(r8 << 16 | g8 << 8 | b8);
        }
        Self { lut }
    }

    /// Koryguje jeden piksel `0x00RRGGBB` (używa 5 najstarszych bitów każdego kanału).
    pub fn pixel(&self, rgb: u32) -> u32 {
        let (r, g, b) = ((rgb >> 19) & 31, (rgb >> 11) & 31, (rgb >> 3) & 31);
        self.lut[(b << 10 | g << 5 | r) as usize]
    }

    pub fn apply(&self, src: &[u32], dst: &mut [u32]) {
        for (d, &s) in dst.iter_mut().zip(src) {
            *d = self.pixel(s);
        }
    }
}

/// Średnia z poprzedniej i bieżącej klatki – imituje „poświatę” wolnego LCD,
/// którą wykorzystywały gry do efektu przezroczystości (migotanie co klatkę).
pub fn blend(prev: &[u32], cur: &[u32], dst: &mut [u32]) {
    for ((d, &p), &c) in dst.iter_mut().zip(prev).zip(cur) {
        // Średnia bez przepełnienia: (a & b) + ((a ^ b) >> 1) na każdym kanale naraz.
        *d = (p & c) + (((p ^ c) & 0x00FE_FEFE) >> 1);
    }
}

/// Filtr obrazu nakładany przy powiększaniu (nie dotyczy zrzutów ekranu ani nagrań – te są „surowe”).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    /// Ostre piksele (domyślnie).
    #[default]
    Off,
    /// Ciemniejsza ostatnia linia każdego piksela – jak na wyświetlaczu CRT.
    Scanlines,
    /// Ciemna siatka między pikselami – jak na matrycy LCD z oryginalnego GBA/GBA SP.
    LcdGrid,
    /// Scale2x (AdvMAME2x): wygładza ukośne krawędzie bez rozmywania i bez nowych kolorów.
    Scale2x,
}

impl Filter {
    pub const ALL: [Filter; 4] = [
        Filter::Off,
        Filter::Scanlines,
        Filter::LcdGrid,
        Filter::Scale2x,
    ];

    /// Identyfikator w pliku ustawień.
    pub fn code(self) -> &'static str {
        match self {
            Filter::Off => "off",
            Filter::Scanlines => "scanlines",
            Filter::LcdGrid => "lcd",
            Filter::Scale2x => "scale2x",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.code() == s)
    }

    /// Współczynnik powiększenia tekstury dla filtra przy skali okna `scale` (zawsze ≥ 2 dla
    /// filtrów, żeby było gdzie narysować linie/siatkę; maks. 5 jak przy zwykłym ostrym skalowaniu).
    pub fn factor(self, scale: f32) -> usize {
        let up = scale.ceil().max(1.0) as usize;
        match self {
            Filter::Off => 1,
            Filter::Scanlines | Filter::LcdGrid => up.clamp(3, 5),
            Filter::Scale2x => 2 * (up.div_ceil(2)).clamp(1, 2),
        }
    }
}

/// Mnoży kanały RGB piksela RGBA przez `num/256`.
fn shade(px: [u8; 4], num: u32) -> [u8; 4] {
    let f = |c: u8| ((u32::from(c) * num + 128) >> 8).min(255) as u8;
    [f(px[0]), f(px[1]), f(px[2]), px[3]]
}

/// Scale2x (AdvMAME2x) dla obrazu RGBA `w`×`h`; wynik ma wymiary 2w×2h.
fn scale2x(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let at = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * w + x) * 4;
        [src[i], src[i + 1], src[i + 2], src[i + 3]]
    };
    let mut out = vec![0u8; w * h * 16];
    for y in 0..h {
        for x in 0..w {
            let p = at(x, y);
            let a = at(x, y.saturating_sub(1));
            let d = at(x, (y + 1).min(h - 1));
            let c = at(x.saturating_sub(1), y);
            let b = at((x + 1).min(w - 1), y);
            let e0 = if c == a && c != d && a != b { a } else { p };
            let e1 = if a == b && a != c && b != d { b } else { p };
            let e2 = if d == c && d != b && c != a { c } else { p };
            let e3 = if b == d && b != a && d != c { d } else { p };
            for (n, e) in [e0, e1, e2, e3].into_iter().enumerate() {
                let (ox, oy) = (x * 2 + n % 2, y * 2 + n / 2);
                let o = (oy * w * 2 + ox) * 4;
                out[o..o + 4].copy_from_slice(&e);
            }
        }
    }
    out
}

/// Powiększa obraz RGBA `w`×`h` o całkowity `k` (najbliższy sąsiad); `shade_px(sub_x, sub_y)`
/// zwraca jasność (0–256) piksela w obrębie bloku k×k.
fn expand(
    src: &[u8],
    w: usize,
    h: usize,
    k: usize,
    shade_px: impl Fn(usize, usize) -> u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * k * k * 4);
    for y in 0..h * k {
        for x in 0..w * k {
            let i = ((y / k) * w + x / k) * 4;
            let px = [src[i], src[i + 1], src[i + 2], src[i + 3]];
            out.extend_from_slice(&shade(px, shade_px(x % k, y % k)));
        }
    }
    out
}

/// Stosuje filtr i zwraca obraz RGBA o wymiarach `(w*k)`×`(h*k)`, gdzie `k = filter.factor(..)`
/// przekazane w `k`. Dla [`Filter::Off`] to zwykłe powiększenie najbliższym sąsiadem.
pub fn apply_filter(filter: Filter, src: &[u8], w: usize, h: usize, k: usize) -> Vec<u8> {
    match filter {
        Filter::Off => expand(src, w, h, k, |_, _| 256),
        Filter::Scanlines => expand(src, w, h, k, |_, sy| if sy + 1 == k { 128 } else { 256 }),
        Filter::LcdGrid => expand(src, w, h, k, |sx, sy| {
            if sx + 1 == k || sy + 1 == k { 150 } else { 256 }
        }),
        Filter::Scale2x => {
            let doubled = scale2x(src, w, h);
            let m = (k / 2).max(1);
            expand(&doubled, w * 2, h * 2, m, |_, _| 256)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correction_keeps_black_and_white() {
        let cc = ColorCorrection::new();
        assert_eq!(cc.pixel(0x0000_0000), 0x0000_0000);
        assert_eq!(cc.pixel(0x00FF_FFFF), 0x00FF_FFFF);
    }

    #[test]
    fn correction_darkens_midtones_and_mixes_channels() {
        let cc = ColorCorrection::new();
        let mid = cc.pixel(0x0080_8080);
        assert!((mid & 0xFF) < 0x80, "gamma LCD ma przyciemniać półtony");
        // Czysty czerwony zyskuje trochę błękitu (przesłuch), a zieleń zostaje zerowa.
        let red = cc.pixel(0x00FF_0000);
        assert_eq!((red >> 8) & 0xFF, 0);
        assert!(red & 0xFF > 0 && (red >> 16) < 0xFF);
    }

    #[test]
    fn blend_averages_channels_without_overflow() {
        let mut out = [0u32; 2];
        blend(
            &[0x00FF_FFFF, 0x0010_2030],
            &[0x0000_0000, 0x0030_4050],
            &mut out,
        );
        assert_eq!(out[0], 0x007F_7F7F);
        assert_eq!(out[1], 0x0020_3040);
    }

    fn solid(w: usize, h: usize, px: [u8; 4]) -> Vec<u8> {
        px.repeat(w * h)
    }

    #[test]
    fn filter_codes_round_trip() {
        for f in Filter::ALL {
            assert_eq!(Filter::from_code(f.code()), Some(f));
        }
        assert_eq!(Filter::from_code("xbr"), None);
        assert_eq!(Filter::default(), Filter::Off);
    }

    #[test]
    fn factors_are_bounded_and_even_for_scale2x() {
        for s in [0.5f32, 1.0, 2.3, 3.0, 4.2, 6.75, 12.0] {
            for f in Filter::ALL {
                let k = f.factor(s);
                assert!(k <= 5, "{f:?} at {s} -> {k}");
                if f == Filter::Scale2x {
                    assert_eq!(k % 2, 0);
                }
                if matches!(f, Filter::Scanlines | Filter::LcdGrid) {
                    assert!(k >= 3);
                }
            }
        }
    }

    #[test]
    fn off_is_plain_nearest_neighbour() {
        let src = [10, 20, 30, 255, 40, 50, 60, 255];
        let out = apply_filter(Filter::Off, &src, 2, 1, 2);
        assert_eq!(out.len(), 2 * 2 * 2 * 4);
        assert_eq!(&out[0..4], &src[0..4]);
        assert_eq!(&out[4..8], &src[0..4]);
        assert_eq!(&out[8..12], &src[4..8]);
    }

    #[test]
    fn scanlines_darken_only_the_last_row_of_each_pixel() {
        let out = apply_filter(
            Filter::Scanlines,
            &solid(1, 1, [200, 100, 50, 255]),
            1,
            1,
            3,
        );
        let px = |y: usize| out[y * 3 * 4];
        assert_eq!(px(0), 200);
        assert_eq!(px(1), 200);
        assert_eq!(px(2), 100); // 50 %
    }

    #[test]
    fn lcd_grid_darkens_right_column_and_bottom_row() {
        let out = apply_filter(Filter::LcdGrid, &solid(1, 1, [255, 255, 255, 255]), 1, 1, 3);
        let px = |x: usize, y: usize| out[(y * 3 + x) * 4];
        assert_eq!(px(0, 0), 255);
        assert!(px(2, 0) < 255 && px(0, 2) < 255 && px(2, 2) < 255);
        assert_eq!(out[3], 255, "alfa zostaje");
    }

    #[test]
    fn scale2x_keeps_flat_areas_and_smooths_a_diagonal() {
        let flat = apply_filter(Filter::Scale2x, &solid(3, 3, [9, 9, 9, 255]), 3, 3, 2);
        assert!(flat.chunks(4).all(|p| p == [9, 9, 9, 255]));
        // Przekątna: biały piksel w rogu czarnego tła – górny lewy narożnik środka dostaje kolor sąsiadów.
        let w = [255, 255, 255, 255];
        let b = [0, 0, 0, 255];
        let mut src = Vec::new();
        for px in [w, w, b, w, b, b, b, b, b] {
            src.extend_from_slice(&px);
        }
        let out = apply_filter(Filter::Scale2x, &src, 3, 3, 2);
        let at = |x: usize, y: usize| out[(y * 6 + x) * 4];
        // Środkowy (czarny) piksel (1,1): jego narożnik E0 ma górę i lewo białe → przejmuje biel.
        assert_eq!(at(2, 2), 255);
        assert_eq!(at(3, 3), 0);
        assert_eq!(out.len(), 3 * 2 * 3 * 2 * 4);
    }

    #[test]
    fn scale2x_can_be_enlarged_further() {
        let out = apply_filter(Filter::Scale2x, &solid(2, 2, [1, 2, 3, 255]), 2, 2, 4);
        assert_eq!(out.len(), 2 * 4 * 2 * 4 * 4);
    }
}
