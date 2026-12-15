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
}
